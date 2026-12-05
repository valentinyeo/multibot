use crate::{
    app::MultibotView,
    theme::{self, RADIUS_MODAL, RADIUS_ROW},
};
use gpui_kit::base::TestTextExt;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Window,
    component::{h_flex, input::InlineToken, v_flex},
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::workspaces::parse_session_key;
use multibot_proto::AgentKind;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MentionTarget {
    pub name: String,
    pub session_key: String,
    pub session_id: String,
    pub detail: String,
    pub workspace: String,
    /// Other names that also mention this session, matched case-insensitively,
    /// such as a room member's daemon alias (`@ht-flags-lead`).
    pub aliases: Vec<String>,
}

#[derive(Default)]
pub(crate) struct MentionPickerState {
    pub trigger: Option<Range<usize>>,
    pub filtered: Vec<MentionTarget>,
    pub selected: usize,
    dismissed: Option<(String, usize)>,
}

impl MentionPickerState {
    pub fn is_open(&self) -> bool {
        self.trigger.is_some()
    }
    pub fn close(&mut self) {
        self.trigger = None;
        self.filtered.clear();
        self.selected = 0;
    }
    pub fn dismiss(&mut self, text: &str, caret: usize) {
        self.close();
        self.dismissed = Some((text.into(), caret));
    }
    pub fn sync(&mut self, text: &str, caret: usize, targets: Vec<MentionTarget>) {
        if self
            .dismissed
            .as_ref()
            .is_some_and(|(s, c)| s == text && *c == caret)
        {
            return;
        }
        self.dismissed = None;
        let Some(prefix) = text.get(..caret) else {
            self.close();
            return;
        };
        let Some(start) = prefix.rfind('@') else {
            self.close();
            return;
        };
        let query = &prefix[start + 1..];
        // Inner spaces are allowed so `@multi bot` works; a trailing space,
        // a newline or a leading space still means the user moved on.
        if (start > 0
            && !prefix[..start]
                .chars()
                .last()
                .is_some_and(char::is_whitespace))
            || query.contains(['{', '}', '\n', '\r'])
            || query.starts_with(char::is_whitespace)
            || query.ends_with(char::is_whitespace)
            || query.chars().count() > MAX_QUERY_CHARS
        {
            self.close();
            return;
        }
        let filtered = rank_targets(targets, query);
        if filtered.is_empty() && query.contains(char::is_whitespace) {
            self.close();
            return;
        }
        if self.filtered != filtered {
            self.selected = 0;
        }
        self.filtered = filtered;
        self.trigger = Some(start..caret);
    }
}

const MAX_QUERY_CHARS: usize = 64;

/// Lowercase alphanumerics only, so "Multi Bot-Desktop_2" becomes "multibotdesktop2".
fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut rest = haystack.chars();
    needle.chars().all(|n| rest.any(|h| h == n))
}

/// Lower is better; `None` means no match. `query` must already be lowercase.
fn field_rank(field: &str, query: &str, squashed: &str, fuzzy: bool) -> Option<u8> {
    let field = field.to_lowercase();
    let flat = squash(&field);
    let starts_word = |i: usize| field[..i].chars().last().is_none_or(|c| !c.is_alphanumeric());
    let has_squashed = !squashed.is_empty();
    if field == query || (has_squashed && flat == squashed) {
        Some(0)
    } else if field.starts_with(query) {
        Some(1)
    } else if has_squashed && flat.starts_with(squashed) {
        Some(2)
    } else if field.match_indices(query).any(|(i, _)| starts_word(i)) {
        Some(3)
    } else if field.contains(query) {
        Some(4)
    } else if has_squashed && flat.contains(squashed) {
        Some(5)
    } else if fuzzy && has_squashed && is_subsequence(squashed, &flat) {
        Some(6)
    } else {
        None
    }
}

/// Fuzzy subsequence matching only applies to names, and only for single-word
/// queries, so prose after a mention closes the picker instead of matching.
/// Direct name matches always outrank room aliases, workspace names, fuzzy name
/// subsequences, and raw session IDs.
fn match_rank(target: &MentionTarget, query: &str) -> Option<(u8, u8)> {
    let squashed = squash(query);
    let fuzzy = !query.contains(char::is_whitespace);
    let name_rank = (!target.name.is_empty())
        .then(|| field_rank(&target.name, query, &squashed, fuzzy))
        .flatten()
        .map(|rank| (if rank <= 5 { 0 } else { 3 }, rank));
    let alias_rank = target
        .aliases
        .iter()
        .filter(|alias| !alias.is_empty())
        .filter_map(|alias| field_rank(alias, query, &squashed, false))
        .map(|rank| (1, rank))
        .min();
    let workspace_rank = (!target.workspace.is_empty())
        .then(|| field_rank(&target.workspace, query, &squashed, false))
        .flatten()
        .map(|rank| (2, rank));
    let id_rank = (!target.session_id.is_empty())
        .then(|| field_rank(&target.session_id, query, &squashed, false))
        .flatten()
        .map(|rank| (4, rank));
    [name_rank, alias_rank, workspace_rank, id_rank]
        .into_iter()
        .flatten()
        .min()
}

/// Best matches first; ties keep the original order. An empty query keeps everything.
fn rank_targets(targets: Vec<MentionTarget>, query: &str) -> Vec<MentionTarget> {
    let query = query.to_lowercase();
    if query.is_empty() {
        return targets;
    }
    let mut ranked: Vec<_> = targets
        .into_iter()
        .filter_map(|t| Some((match_rank(&t, &query)?, t)))
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, t)| t).collect()
}

fn boundary(text: &str, end: usize) -> bool {
    text.get(end..)
        .and_then(|s| s.chars().next())
        .is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-'))
}

#[derive(Debug)]
pub(crate) struct MentionOccurrence {
    pub range: Range<usize>,
    pub label: String,
    pub target: Option<MentionTarget>,
}

/// Skip code, emails and existing Markdown links. An explicit ID always beats a name.
pub(crate) fn occurrences(text: &str, targets: &[MentionTarget]) -> Vec<MentionOccurrence> {
    let mut found = Vec::new();
    let mut offset = 0;
    let mut fence: Option<char> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker = trimmed.chars().next().unwrap();
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
            offset += line.len();
            continue;
        }
        if fence.is_some() {
            offset += line.len();
            continue;
        }
        let mut code_ticks = 0;
        let mut bracket_depth = 0usize;
        let mut i = 0;
        while i < line.len() {
            let ch = line[i..].chars().next().unwrap();
            if ch == '`' {
                let n = line[i..].chars().take_while(|c| *c == '`').count();
                if code_ticks == 0 {
                    code_ticks = n;
                } else if code_ticks == n {
                    code_ticks = 0;
                }
                i += n;
                continue;
            }
            if code_ticks > 0 {
                i += ch.len_utf8();
                continue;
            }
            if ch == '[' {
                bracket_depth += 1;
            }
            if ch == ']' {
                bracket_depth = bracket_depth.saturating_sub(1);
            }
            if ch != '@'
                || bracket_depth > 0
                || (i > 0
                    && line[..i].chars().last().is_some_and(|c| {
                        c.is_alphanumeric() || matches!(c, '_' | '/' | '\\' | '`')
                    }))
            {
                i += ch.len_utf8();
                continue;
            }
            let rest = &line[i + 1..];
            let explicit = rest
                .find('{')
                .filter(|open| *open <= 256 && !rest[..*open].contains(['@', '\n', '[', ']']))
                .and_then(|open| {
                    let end = rest[open + 1..].find('}')? + open + 1;
                    let sid = &rest[open + 1..end];
                    if open == 0
                        || sid.is_empty()
                        || sid.len() > 128
                        || sid
                            .chars()
                            .any(|c| c.is_whitespace() || matches!(c, '{' | '}'))
                    {
                        return None;
                    }
                    let target = targets.iter().find(|t| t.session_id == sid).cloned();
                    let name = target.as_ref().map_or(&rest[..open], |t| t.name.as_str());
                    Some((end + 2, format!("@{name}"), target))
                });
            let matched = explicit.or_else(|| {
                let mut matching: Vec<_> = targets
                    .iter()
                    .filter(|t| rest.starts_with(&t.name) && boundary(rest, t.name.len()))
                    .collect();
                matching.sort_by_key(|t| std::cmp::Reverse(t.name.len()));
                let target = matching.first()?;
                if matching.iter().filter(|t| t.name == target.name).count() != 1 {
                    return None;
                }
                Some((
                    target.name.len() + 1,
                    format!("@{}", target.name),
                    Some((*target).clone()),
                ))
            });
            // An alias renders under the session's name: `@ht-flags-lead` shows `@HT Flags Lead`.
            let matched = matched.or_else(|| {
                let mut matching: Vec<_> = targets
                    .iter()
                    .filter_map(|t| {
                        t.aliases
                            .iter()
                            .filter(|a| {
                                let head = rest.get(..a.len());
                                !a.is_empty()
                                    && head.is_some_and(|h| h.eq_ignore_ascii_case(a))
                                    && boundary(rest, a.len())
                            })
                            .map(String::len)
                            .max()
                            .map(|len| (t, len))
                    })
                    .collect();
                matching.sort_by_key(|(_, len)| std::cmp::Reverse(*len));
                let (target, len) = *matching.first()?;
                if matching.iter().filter(|(_, n)| *n == len).count() != 1 {
                    return None;
                }
                Some((len + 1, format!("@{}", target.name), Some(target.clone())))
            });
            if let Some((length, label, target)) = matched {
                found.push(MentionOccurrence {
                    range: offset + i..offset + i + length,
                    label,
                    target,
                });
                i += length;
            } else {
                i += 1;
            }
        }
        offset += line.len();
    }
    found
}

pub(crate) fn mention_url(key: &str) -> String {
    let hex: String = key.bytes().map(|b| format!("{b:02x}")).collect();
    format!("multibot-session://{hex}")
}

pub(crate) fn key_from_url(url: &str) -> Option<String> {
    let hex = url.strip_prefix("multibot-session://")?;
    if hex.len() > 4096 || hex.len() % 2 != 0 {
        return None;
    }
    let bytes: Option<Vec<u8>> = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            Some((char::from(pair[0]).to_digit(16)? * 16 + char::from(pair[1]).to_digit(16)?) as u8)
        })
        .collect();
    String::from_utf8(bytes?).ok()
}

pub(crate) fn render_mentions(text: &str, targets: &[MentionTarget]) -> String {
    let mut rendered = text.to_string();
    for mention in occurrences(text, targets).into_iter().rev() {
        let label: String = mention
            .label
            .chars()
            .flat_map(|c| {
                if matches!(c, '\\' | '[' | ']' | '*' | '_' | '`') {
                    vec!['\\', c]
                } else {
                    vec![c]
                }
            })
            .collect();
        let replacement = mention.target.map_or(label.clone(), |t| {
            format!("[{label}]({})", mention_url(&t.session_key))
        });
        rendered.replace_range(mention.range, &replacement);
    }
    rendered
}

pub(crate) fn bare_mention(
    label: SharedString,
    key: &str,
    line_height: gpui_kit::Pixels,
    favicon: Option<AnyElement>,
) -> gpui_kit::Div {
    let agent = parse_session_key(key).map(|(_, agent, _)| agent);
    let kind = match agent {
        Some("claude") => AgentKind::Claude,
        Some("codex") => AgentKind::Codex,
        Some("antigravity") => AgentKind::Antigravity,
        Some("pi") => AgentKind::Pi,
        Some("cursor") => AgentKind::Cursor,
        _ => AgentKind::Shell,
    };
    let tint = MultibotView::agent_color(kind);
    let initial = label
        .trim_start_matches('@')
        .chars()
        .next()
        .unwrap_or('B')
        .to_uppercase()
        .to_string();
    h_flex()
        .items_center()
        .gap_1()
        .h(line_height)
        .line_height(line_height)
        .text_color(tint)
        .child(favicon.unwrap_or_else(|| {
            div()
                .size(px(14.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(tint.opacity(0.16))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.0))
                .line_height(px(14.0))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(initial.clone())
                .test_text(initial)
                .into_any_element()
        }))
        .child(div().child(label.clone()).test_text(label))
}

/// The picker's grey detail line: agent, working directory and host.
pub(crate) fn mention_detail(agent: AgentKind, cwd: Option<&str>, host: &str) -> String {
    format!("{} · {} · {host}", agent.label(), cwd.unwrap_or(""))
}

impl MultibotView {
    /// A session's `F2` title on one line, without the `{}` that delimit explicit IDs.
    pub(crate) fn mention_name(&self, key: &str, title: &str) -> String {
        self.sidebar_state
            .workspace_store
            .effective_title(key, title)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace(['{', '}'], "")
    }

    pub(crate) fn mention_workspace(&self, key: &str) -> Option<String> {
        let store = &self.sidebar_state.workspace_store;
        store
            .workspace_by_id(&store.effective_workspace_id(key))
            .map(|w| w.name.clone())
    }

    /// Chat targets plus the open room's members, so a room's `@alias` history renders as chips.
    pub(crate) fn render_mention_targets(&self, cx: &gpui_kit::App) -> Vec<MentionTarget> {
        let mut targets = self.mention_targets();
        for member in self.room_mention_targets(cx).unwrap_or_default() {
            match targets
                .iter_mut()
                .find(|t| t.session_key == member.session_key)
            {
                Some(target) => target.aliases = member.aliases,
                None => targets.push(member),
            }
        }
        targets
    }

    pub(crate) fn mention_targets(&self) -> Vec<MentionTarget> {
        let mut targets: Vec<_> = self
            .session_inputs()
            .into_iter()
            .filter(|s| !s.summary.archived)
            .map(|s| MentionTarget {
                name: self.mention_name(&s.key, &s.summary.title),
                session_key: s.key.clone(),
                session_id: s.summary.id.clone(),
                detail: mention_detail(s.summary.agent, s.summary.cwd.as_deref(), s.host),
                workspace: self
                    .mention_workspace(&s.key)
                    .or_else(|| s.summary.workspace.clone())
                    .unwrap_or_default(),
                aliases: Vec::new(),
            })
            .filter(|t| !t.name.is_empty())
            .collect();
        targets.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.session_key.cmp(&b.session_key))
        });
        targets
    }

    pub(crate) fn sync_mention_picker(&mut self, cx: &mut Context<Self>) {
        let was_open = self.mention_picker_state.is_open();
        if self.main_surface != crate::state::MainSurface::Chat
            || self.chat_state.find_open
            || self.active_modal != crate::state::ActiveModal::None
            || self.slash_picker_state.browse_mode
        {
            self.mention_picker_state.close();
            if was_open {
                cx.notify();
            }
            return;
        }
        let input = self.inputs.prompt_input.read(cx);
        let text = input.value().to_string();
        let caret = input.cursor();
        if !text[..caret].contains('@') {
            self.mention_picker_state.sync(&text, caret, Vec::new());
            if was_open {
                cx.notify();
            }
            return;
        }
        // Completed atomic mentions must not reopen autocomplete on a caret move.
        if input
            .tokens()
            .iter()
            .any(|s| s.range().start < caret && caret <= s.range().end)
        {
            self.mention_picker_state.close();
            if was_open {
                cx.notify();
            }
            return;
        }
        let tokens: Vec<Range<usize>> = input
            .tokens()
            .iter()
            .map(|s| s.range().start..s.range().end)
            .collect();
        let targets = self
            .room_mention_targets(cx)
            .unwrap_or_else(|| self.mention_targets());
        self.mention_picker_state.sync(&text, caret, targets);
        // Queries may contain spaces, so never let one start inside a finished mention.
        if self
            .mention_picker_state
            .trigger
            .as_ref()
            .is_some_and(|t| tokens.iter().any(|r| r.start < t.end && t.start < r.end))
        {
            self.mention_picker_state.close();
        }
        if self.mention_picker_state.is_open() {
            self.slash_picker_state.close();
        }
        if was_open || self.mention_picker_state.is_open() {
            cx.notify();
        }
    }

    pub(crate) fn accept_mention(
        &mut self,
        target: MentionTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(range) = self.mention_picker_state.trigger.clone() else {
            return;
        };
        let token = InlineToken::new(target.session_key, format!("@{}", target.name));
        self.inputs.prompt_input.update(cx, |input, cx| {
            if input
                .replace_range_with_token(range, token, window, cx)
                .is_ok()
            {
                input.replace(" ", window, cx);
                input.focus(window, cx);
            }
        });
        self.mention_picker_state.close();
        self.chat_state.slash_sync_pending = false;
        cx.notify();
    }

    pub(crate) fn handle_mention_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.mention_picker_state.is_open() {
            return false;
        }
        let state = &mut self.mention_picker_state;
        match key.to_ascii_lowercase().as_str() {
            "escape" => {
                let input = self.inputs.prompt_input.read(cx);
                state.dismiss(input.value().as_ref(), input.cursor());
            }
            "up" => {
                state.selected = state.selected.saturating_sub(1);
            }
            "down" => {
                state.selected = (state.selected + 1).min(state.filtered.len().saturating_sub(1));
            }
            "enter" | "tab" => {
                if let Some(target) = state.filtered.get(state.selected).cloned() {
                    self.accept_mention(target, window, cx);
                }
            }
            _ => return false,
        }
        self.chat_state.slash_sync_pending = false;
        cx.notify();
        true
    }

    pub(crate) fn bound_mention_prompt(&self, cx: &gpui_kit::App) -> String {
        let input = self.inputs.prompt_input.read(cx);
        let mut content = input.content();
        // Inside a room only its members are mentionable, offline ones included.
        let targets = self
            .room_mention_targets(cx)
            .unwrap_or_else(|| self.mention_targets());
        for mention in occurrences(&input.value(), &targets) {
            if !input.value()[mention.range.clone()].ends_with('}')
                && !input.tokens().iter().any(|span| {
                    span.range().start < mention.range.end && mention.range.start < span.range().end
                })
                && let Some(target) = mention.target
                && let Ok(bound) = content.clone().with_token(
                    mention.range,
                    InlineToken::new(target.session_key, mention.label),
                )
            {
                content = bound;
            }
        }
        crate::chat_view::compose_snippet_quotes(&content, &self.chat_state.quoted_snippets)
    }

    pub(crate) fn jump_mention_url(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        let Some(key) = key_from_url(url) else {
            return false;
        };
        self.open_session_key_with_tracking(&key, false, cx);
        true
    }

    pub(crate) fn render_mention_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.mention_picker_state.is_open() {
            return None;
        }
        let state = &self.mention_picker_state;
        let mut list = v_flex().gap_0p5().p_1p5();
        if state.filtered.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(theme::text_muted())
                    .child("No matching live sessions."),
            );
        }
        let start = state.selected.saturating_sub(7);
        for (index, target) in state.filtered.iter().enumerate().skip(start).take(8) {
            let picked = target.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("mention-item-{index}")))
                    .role(Role::Button)
                    .test_support()
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_ROW)
                    .bg(if index == state.selected {
                        theme::bg_active_row()
                    } else {
                        theme::bg_surface()
                    })
                    .hover(|s| s.bg(theme::bg_hover()))
                    .cursor_pointer()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .when_some(
                                self.render_session_favicon_image(
                                    &target.session_key,
                                    "mention-picker",
                                    16.0,
                                ),
                                |el, favicon| el.child(favicon),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme::accent_blue())
                                    .child(format!("@{}", target.name)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child(target.detail.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(target.session_id.clone()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.accept_mention(picked.clone(), window, cx);
                        }),
                    ),
            );
        }
        Some(
            div()
                .id("mention-picker")
                .test_support()
                .w_full()
                .child(
                    v_flex()
                        .id("mention-picker-popover")
                        .rounded(RADIUS_MODAL)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .shadow_lg()
                        .occlude()
                        .child(
                            div()
                                .px_3()
                                .pt_2()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Mention a session"),
                        )
                        .child(list)
                        .child(
                            div()
                                .px_3()
                                .pb_2()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("↑ ↓ Choose · Enter / Tab Insert · Esc Dismiss"),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(id: &str) -> MentionTarget {
        MentionTarget {
            name: "Same Name".into(),
            session_id: id.into(),
            session_key: format!("host:claude:{id}"),
            detail: "CL · /repo".into(),
            workspace: "Workspace".into(),
            aliases: Vec::new(),
        }
    }
    #[test]
    fn picker_trigger_filter_and_dismissal() {
        let mut state = MentionPickerState::default();
        state.sync("@", 1, vec![target("a"), target("b")]);
        assert!(state.is_open());
        assert_eq!(state.filtered.len(), 2);
        state.sync("hello @WORK", 11, vec![target("a")]);
        assert_eq!(state.filtered.len(), 1);
        state.dismiss("hello @WORK", 11);
        state.sync("hello @WORK", 11, vec![target("a")]);
        assert!(!state.is_open());
        state.sync("a@b", 3, vec![target("a")]);
        assert!(!state.is_open());
    }
    fn named(names: &[&str]) -> Vec<MentionTarget> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| MentionTarget {
                name: (*name).into(),
                session_id: format!("id-{i}"),
                session_key: format!("host:claude:id-{i}"),
                detail: String::new(),
                workspace: String::new(),
                aliases: Vec::new(),
            })
            .collect()
    }
    fn picked(text: &str, targets: Vec<MentionTarget>) -> Option<Vec<String>> {
        let mut state = MentionPickerState::default();
        state.sync(text, text.len(), targets);
        state
            .is_open()
            .then(|| state.filtered.iter().map(|t| t.name.clone()).collect())
    }
    #[test]
    fn mention_search_ignores_spaces_and_matches_fuzzy_prefixes() {
        let bots = || {
            named(&[
                "Alpha Desk",
                "Multi Bot Android",
                "Multi Bot Design",
                "Multi Bot Desktop",
            ])
        };
        for query in [
            "@multibo",
            "@multibot",
            "@multibotdesk",
            "@desk",
            "@mbd",
            "@MultiBotDesk",
            "@multi bot desk",
            "@multi-bot_desk",
        ] {
            let names = picked(&format!("ask {query}"), bots())
                .unwrap_or_else(|| panic!("{query} closed the picker"));
            assert!(
                names.iter().any(|n| n == "Multi Bot Desktop"),
                "{query} missed Multi Bot Desktop: {names:?}"
            );
        }
        assert_eq!(
            picked("@multibotdesk", bots()).unwrap(),
            ["Multi Bot Desktop"]
        );
        assert_eq!(
            picked("@multibo", bots()).unwrap(),
            ["Multi Bot Android", "Multi Bot Design", "Multi Bot Desktop"]
        );
        assert_eq!(
            picked("@desk", bots()).unwrap(),
            ["Alpha Desk", "Multi Bot Desktop"]
        );
        // A trailing space, or prose after a mention, closes the picker.
        assert_eq!(picked("@multi ", bots()), None);
        assert_eq!(picked("@desk please check", bots()), None);
        assert_eq!(picked("@ desk", bots()), None);
    }
    #[test]
    fn exact_and_prefix_matches_outrank_fuzzy_matches() {
        let targets = named(&[
            "Multi Bot Desktop",
            "Mobile Build Daemon",
            "Team MBD",
            "MBD Tools",
            "MBD",
        ]);
        assert_eq!(
            picked("@mbd", targets).unwrap(),
            [
                "MBD",
                "MBD Tools",
                "Team MBD",
                "Multi Bot Desktop",
                "Mobile Build Daemon"
            ]
        );
        let targets = named(&["Old Multibot Notes", "Multi Bot Desktop", "Multibot Core"]);
        assert_eq!(
            picked("@multibot", targets).unwrap(),
            ["Multibot Core", "Multi Bot Desktop", "Old Multibot Notes"]
        );
    }
    #[test]
    fn name_matches_outrank_workspace_matches() {
        let vstack_targets: Vec<MentionTarget> = [
            "Deepseek Price Researcher",
            "Poteto",
            "SF Board Police",
            "Skill Housekeeping",
            "VPS Admin Hetzner, Contabo",
            "Vstack Maintainer",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, name)| MentionTarget {
            name: name.into(),
            session_id: format!("id-{i}"),
            session_key: format!("host:claude:id-{i}"),
            detail: String::new(),
            workspace: "Vstack".into(),
            aliases: Vec::new(),
        })
        .collect();
        let names = picked("@vstack", vstack_targets).unwrap();
        assert_eq!(names[0], "Vstack Maintainer");
        assert_eq!(names.len(), 6);

        let multibot_targets: Vec<MentionTarget> = ["New Pi test", "Multi Bot Desktop"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| MentionTarget {
                name: name.into(),
                session_id: format!("mb-{i}"),
                session_key: format!("host:claude:mb-{i}"),
                detail: String::new(),
                workspace: "Multi Bot".into(),
                aliases: Vec::new(),
            })
            .collect();
        assert_eq!(
            picked("@multibot", multibot_targets).unwrap(),
            ["Multi Bot Desktop", "New Pi test"]
        );
    }
    #[test]
    fn empty_query_keeps_every_target_in_original_order() {
        let order = ["Zeta", "Alpha", "Multi Bot Desktop", "Beta"];
        assert_eq!(picked("@", named(&order)).unwrap(), order);
        assert_eq!(picked("hi @", named(&order)).unwrap(), order);
    }
    #[test]
    fn explicit_id_renders_clean_and_plain_duplicate_is_not_guessed() {
        let targets = vec![target("a"), target("b")];
        let rendered = render_mentions("Ask @Same Name{b} now", &targets);
        assert_eq!(
            rendered,
            format!("Ask [@Same Name]({}) now", mention_url("host:claude:b"))
        );
        assert!(!rendered.contains("{b}"));
        assert_eq!(render_mentions("@Same Name", &targets), "@Same Name");
        assert_eq!(
            key_from_url(&mention_url("host:claude:b")).unwrap(),
            "host:claude:b"
        );
        let code = "`@Same Name{b}`\n```\n@Same Name{b}\n```\na@Same Name{b}";
        assert_eq!(render_mentions(code, &targets), code);
        assert_eq!(render_mentions("@Offline{gone}", &[]), "@Offline");
    }
}
