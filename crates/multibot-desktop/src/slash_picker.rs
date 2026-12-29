use crate::app::MultibotView;
use crate::state::SharedAppStore;
use crate::theme::{self, RADIUS_CHIP, RADIUS_MODAL, RADIUS_ROW};
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Window,
    component::{h_flex, v_flex},
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::workspaces::now_unix_ms;
use multibot_core::{SlashCommandUsage, slash_command_frecency_score};
use multibot_proto::{AgentKind, SlashCommandItem};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};

const VISIBLE_ROWS: usize = 8;
const SKILL_TOKEN_PREFIX: &str = "skill:";
const USAGE_LIMITS_DESCRIPTION: &str = "Show 5-hour and weekly subscription limits";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerMode {
    /// `/` command trigger (any agent; start or post-whitespace).
    Slash,
    /// `$` skill trigger (Codex skills ONLY).
    Dollar,
    /// Full command browser opened via `Ctrl+/`.
    Browse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashTrigger {
    pub mode: TriggerMode,
    pub start_byte: usize,
    pub end_byte: usize,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashKeyOutcome {
    Ignored,
    Moved,
    Closed,
    Accepted(SlashCommandItem, Option<SlashTrigger>),
}

#[derive(Debug, Clone)]
pub(crate) struct SlashPickerState {
    pub open: bool,
    pub browse_mode: bool,
    pub browse_anchor_byte: Option<usize>,
    pub agent: AgentKind,
    pub trigger: Option<SlashTrigger>,
    pub daemon_commands: Vec<SlashCommandItem>,
    pub daemon_agent: Option<AgentKind>,
    pub filtered: Vec<SlashCommandItem>,
    pub selected: usize,
    pub scroll_top: usize,
    /// Mirror of `MultibotSettings::slash_command_usage`, keyed by [`usage_key`].
    pub usage: BTreeMap<String, SlashCommandUsage>,
}

impl Default for SlashPickerState {
    fn default() -> Self {
        Self {
            open: false,
            browse_mode: false,
            browse_anchor_byte: None,
            agent: AgentKind::Claude,
            trigger: None,
            daemon_commands: Vec::new(),
            daemon_agent: None,
            filtered: Vec::new(),
            selected: 0,
            scroll_top: 0,
            usage: BTreeMap::new(),
        }
    }
}

impl SlashPickerState {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.browse_mode = false;
        self.browse_anchor_byte = None;
        self.trigger = None;
        self.selected = 0;
        self.scroll_top = 0;
    }

    /// Caches daemon commands from `ServerEvent::Commands`, re-filtering an open picker.
    pub(crate) fn set_daemon_commands(&mut self, agent: AgentKind, items: Vec<SlashCommandItem>) {
        self.daemon_agent = Some(agent);
        self.daemon_commands = items;
        if self.open && self.agent == agent {
            self.refresh_ranked();
        }
    }

    pub(crate) fn sync_from_composer(&mut self, text: &str, caret_byte: usize, agent: AgentKind) {
        self.agent = agent;
        if self.browse_mode {
            let clamped = clamp_char_boundary(text, caret_byte);
            let anchor = self.browse_anchor_byte.unwrap_or(0);
            if clamped < anchor || !text.is_char_boundary(anchor) {
                self.close();
                return;
            }
            let query = text[anchor..clamped]
                .trim()
                .trim_start_matches(['/', '$'])
                .to_string();
            self.set_trigger(SlashTrigger {
                mode: TriggerMode::Browse,
                start_byte: anchor,
                end_byte: clamped,
                query,
            });
            return;
        }

        if let Some(trigger) = detect_trigger(text, caret_byte, agent) {
            self.open = true;
            self.set_trigger(trigger);
        } else {
            self.close();
        }
    }

    /// Opens the full command browser (`Ctrl+/`).
    pub(crate) fn open_browser(&mut self, agent: AgentKind, current_text: &str, caret_byte: usize) {
        let clamped = clamp_char_boundary(current_text, caret_byte);
        self.open = true;
        self.browse_mode = true;
        self.browse_anchor_byte = Some(clamped);
        self.agent = agent;
        self.set_trigger(SlashTrigger {
            mode: TriggerMode::Browse,
            start_byte: clamped,
            end_byte: clamped,
            query: String::new(),
        });
    }

    /// Re-ranks for `trigger`. A changed trigger highlights the new best match instead of
    /// following the row that was highlighted for the previous query.
    fn set_trigger(&mut self, trigger: SlashTrigger) {
        if self.trigger.as_ref() != Some(&trigger) {
            self.filtered.clear();
            self.selected = 0;
            self.scroll_top = 0;
        }
        self.trigger = Some(trigger);
        self.refresh_ranked();
    }

    /// Updates the filter query while in `Ctrl+/` browse mode (wired in M6).
    #[allow(dead_code)]
    pub(crate) fn set_browse_query(&mut self, query: &str) {
        if let Some(ref mut trigger) = self.trigger {
            trigger.query = query.to_string();
            self.refresh_ranked();
        }
    }

    pub(crate) fn effective_catalog(
        &self,
        agent: AgentKind,
        mode: TriggerMode,
    ) -> Vec<SlashCommandItem> {
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut combined = Vec::new();

        if self.daemon_agent == Some(agent) {
            for item in &self.daemon_commands {
                let trigger = if item.trigger.is_empty() {
                    "/".to_string()
                } else {
                    item.trigger.clone()
                };
                let key = (trigger.clone(), item.name.to_ascii_lowercase());
                if seen.insert(key) {
                    let mut cloned = item.clone();
                    cloned.trigger = trigger;
                    combined.push(cloned);
                }
            }
        }

        for item in builtin_commands_for(agent) {
            let key = (item.trigger.clone(), item.name.to_ascii_lowercase());
            if seen.insert(key) {
                combined.push(item);
            }
        }

        combined
            .into_iter()
            .filter(|item| match mode {
                TriggerMode::Dollar => item.trigger == "$",
                TriggerMode::Slash => {
                    item.trigger == "/" || (agent == AgentKind::Codex && item.trigger == "$")
                }
                TriggerMode::Browse => true,
            })
            .collect()
    }

    fn refresh_ranked(&mut self) {
        let prev_key = self
            .filtered
            .get(self.selected)
            .map(|item| (item.trigger.clone(), item.name.to_ascii_lowercase()));

        let (mode, query) = match &self.trigger {
            Some(t) => (t.mode, t.query.as_str()),
            None => (TriggerMode::Browse, ""),
        };

        let catalog = self.effective_catalog(self.agent, mode);
        let now_ms = now_unix_ms();
        // Match quality first, then habit, then the alphabet for everything unused.
        let mut scored: Vec<_> = catalog
            .into_iter()
            .filter_map(|item| {
                let score = score_command(&item.name, &item.description, query)?;
                let (frecency, last_used_ms) =
                    self.usage
                        .get(&usage_key(&item.name))
                        .map_or((0, 0), |usage| {
                            (
                                slash_command_frecency_score(usage, now_ms),
                                usage.last_used_ms,
                            )
                        });
                let name_l = item.name.to_ascii_lowercase();
                let rank = (score, Reverse(frecency), Reverse(last_used_ms), name_l);
                Some((rank, item))
            })
            .collect();

        scored.sort_by(|(a, _), (b, _)| a.cmp(b));

        self.filtered = scored.into_iter().map(|(_, item)| item).collect();

        if self.filtered.is_empty() {
            self.selected = 0;
            self.scroll_top = 0;
            return;
        }

        if let Some((prev_trigger, prev_name)) = prev_key
            && let Some(idx) = self.filtered.iter().position(|item| {
                item.trigger == prev_trigger && item.name.to_ascii_lowercase() == prev_name
            })
        {
            self.selected = idx;
        } else {
            self.selected = 0;
        }
        self.keep_selection_in_view();
    }

    fn keep_selection_in_view(&mut self) {
        let max_scroll_top = self.filtered.len().saturating_sub(VISIBLE_ROWS);
        self.scroll_top = self.scroll_top.min(max_scroll_top);
        if self.selected < self.scroll_top {
            self.scroll_top = self.selected;
        } else if self.selected >= self.scroll_top + VISIBLE_ROWS {
            self.scroll_top = self.selected + 1 - VISIBLE_ROWS;
        }
        self.scroll_top = self.scroll_top.min(max_scroll_top);
    }

    /// Usage keys of the known commands and skills invoked in `text`, each once.
    pub(crate) fn invoked_commands(&self, text: &str, agent: AgentKind) -> BTreeSet<String> {
        let mut invoked = BTreeSet::new();
        for (sigil, mode) in [('/', TriggerMode::Slash), ('$', TriggerMode::Dollar)] {
            let ranges = command_ranges(text, sigil);
            if ranges.is_empty() {
                continue;
            }
            let known: HashSet<String> = self
                .effective_catalog(agent, mode)
                .iter()
                .map(|item| usage_key(&item.name))
                .collect();
            invoked.extend(
                ranges
                    .into_iter()
                    .map(|range| usage_key(&text[range.start + 1..range.end]))
                    .filter(|key| known.contains(key)),
            );
        }
        invoked
    }

    pub(crate) fn handle_key(&mut self, key: &str) -> SlashKeyOutcome {
        if !self.is_open() {
            return SlashKeyOutcome::Ignored;
        }
        match key.to_ascii_lowercase().as_str() {
            "escape" => {
                self.close();
                SlashKeyOutcome::Closed
            }
            "up" => {
                let len = self.filtered.len();
                if len == 0 {
                    return SlashKeyOutcome::Ignored;
                }
                self.selected = (self.selected + len - 1) % len;
                self.keep_selection_in_view();
                SlashKeyOutcome::Moved
            }
            "down" => {
                let len = self.filtered.len();
                if len == 0 {
                    return SlashKeyOutcome::Ignored;
                }
                self.selected = (self.selected + 1) % len;
                self.keep_selection_in_view();
                SlashKeyOutcome::Moved
            }
            "pageup" => {
                let len = self.filtered.len();
                if len == 0 {
                    return SlashKeyOutcome::Ignored;
                }
                let step = VISIBLE_ROWS.min(len);
                self.selected = (self.selected + len - step) % len;
                self.keep_selection_in_view();
                SlashKeyOutcome::Moved
            }
            "pagedown" => {
                let len = self.filtered.len();
                if len == 0 {
                    return SlashKeyOutcome::Ignored;
                }
                let step = VISIBLE_ROWS.min(len);
                self.selected = (self.selected + step) % len;
                self.keep_selection_in_view();
                SlashKeyOutcome::Moved
            }
            "tab" | "enter" => {
                let Some(item) = self.filtered.get(self.selected).cloned() else {
                    return SlashKeyOutcome::Ignored;
                };
                let trigger = self.trigger.clone();
                self.close();
                SlashKeyOutcome::Accepted(item, trigger)
            }
            _ => SlashKeyOutcome::Ignored,
        }
    }
}

/// Key a command's use count is stored under. Harnesses publish the same plugin skill as
/// `poteto-mode`, `pstack:poteto-mode` or both, so the plugin prefix is dropped.
fn usage_key(name: &str) -> String {
    let name = name.trim_end_matches(':');
    name.rsplit(':').next().unwrap_or(name).to_ascii_lowercase()
}

fn clamp_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(s.len());
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

/// Detects an active `/` (any agent) or `$` (Codex ONLY) command trigger at `caret_byte`.
pub fn detect_trigger(text: &str, caret_byte: usize, agent: AgentKind) -> Option<SlashTrigger> {
    let caret = clamp_char_boundary(text, caret_byte);
    let prefix = &text[..caret];
    let mut start = caret;
    for (idx, ch) in prefix.char_indices().rev() {
        if matches!(ch, ' ' | '\t' | '\r' | '\n') {
            break;
        }
        start = idx;
    }
    if start == caret {
        return None;
    }

    let token = &text[start..caret];
    let first = token.chars().next()?;
    match first {
        '/' => Some(SlashTrigger {
            mode: TriggerMode::Slash,
            start_byte: start,
            end_byte: caret,
            query: token[1..].to_string(),
        }),
        '$' => {
            if agent != AgentKind::Codex {
                return None;
            }
            Some(SlashTrigger {
                mode: TriggerMode::Dollar,
                start_byte: start,
                end_byte: caret,
                query: token[1..].to_string(),
            })
        }
        _ => None,
    }
}

/// Slash commands in prose, excluding code, links and filesystem paths.
pub(crate) fn skill_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    command_ranges(text, '/')
}

/// [`skill_ranges`] for either command sigil: `/`, or `$` for Codex skills.
fn command_ranges(text: &str, sigil: char) -> Vec<std::ops::Range<usize>> {
    if !text.contains(sigil) {
        return Vec::new();
    }
    let urls = crate::external_url::url_ranges(text);
    let mut ranges = Vec::new();
    let mut fence = None;
    let mut ticks = 0;
    let mut brackets = 0usize;
    let mut destination = 0usize;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let marker = trimmed.as_bytes().first().copied().unwrap_or_default();
        let count = trimmed.bytes().take_while(|b| *b == marker).count();
        if indent <= 3 && matches!(marker, b'`' | b'~') && count >= 3 && ticks == 0 {
            match fence {
                Some((open, length))
                    if open == marker && count >= length && trimmed[count..].trim().is_empty() =>
                {
                    fence = None
                }
                None => fence = Some((marker, count)),
                _ => {}
            }
            offset += line.len();
            continue;
        }
        if fence.is_some() || indent >= 4 || line.starts_with('\t') {
            offset += line.len();
            continue;
        }
        let mut i = 0;
        while i < line.len() {
            let ch = line[i..].chars().next().unwrap();
            if ch == '\\' {
                i += 1;
                i += line[i..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            if ch == '`' {
                let count = line[i..].bytes().take_while(|b| *b == b'`').count();
                if ticks == 0 {
                    ticks = count;
                } else if ticks == count {
                    ticks = 0;
                }
                i += count;
                continue;
            }
            if ticks == 0 {
                match ch {
                    '[' => brackets += 1,
                    ']' => brackets = brackets.saturating_sub(1),
                    '(' if destination > 0 || (i > 0 && line.as_bytes()[i - 1] == b']') => {
                        destination += 1
                    }
                    ')' => destination = destination.saturating_sub(1),
                    _ if ch == sigil
                        && brackets == 0
                        && destination == 0
                        && (offset + i == 0
                            || text[..offset + i]
                                .chars()
                                .next_back()
                                .is_some_and(char::is_whitespace))
                        && !urls.iter().any(|r| r.contains(&(offset + i))) =>
                    {
                        let start = i;
                        i += 1;
                        while i < line.len()
                            && (line.as_bytes()[i].is_ascii_alphanumeric()
                                || matches!(line.as_bytes()[i], b'-' | b'_' | b':'))
                        {
                            i += 1;
                        }
                        if i > start + 1
                            && line.as_bytes()[start + 1].is_ascii_alphanumeric()
                            && !line[i..].starts_with(['/', '\\'])
                        {
                            ranges.push(offset + start..offset + i);
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            i += ch.len_utf8();
        }
        offset += line.len();
    }
    ranges
}

pub(crate) fn render_skills(text: &str) -> String {
    let mut rendered = text.to_string();
    for range in skill_ranges(text).into_iter().rev() {
        let name = &text[range.start + 1..range.end];
        rendered.replace_range(range, &format!("[/{name}](multibot-skill://{name})"));
    }
    rendered
}

/// 7-tier fuzzy/prefix command scorer matching legacy `chat_complete.zig`.
/// Lower score is better (`0` = exact match, `6` = empty query).
pub fn score_command(name: &str, description: &str, query: &str) -> Option<u16> {
    if query.is_empty() {
        return Some(6);
    }
    if name.eq_ignore_ascii_case(query) {
        return Some(0);
    }
    let name_l = name.to_ascii_lowercase();
    let query_l = query.to_ascii_lowercase();
    if name_l.starts_with(&query_l) {
        return Some(1);
    }
    if starts_with_one_swap(&name_l, &query_l) || prefix_at_word_boundary(&name_l, &query_l, ":-_/")
    {
        return Some(2);
    }
    if name_l.contains(&query_l) {
        return Some(3);
    }
    let desc_l = description.to_ascii_lowercase();
    if desc_l.starts_with(&query_l) || prefix_at_word_boundary(&desc_l, &query_l, " \t.,:;()") {
        return Some(4);
    }
    let mut q_chars = query_l.chars().peekable();
    for ch in name_l.chars() {
        if q_chars.peek() == Some(&ch) {
            q_chars.next();
        }
    }
    if q_chars.peek().is_none() {
        Some(5)
    } else {
        None
    }
}

fn starts_with_one_swap(name_l: &str, query_l: &str) -> bool {
    let nb = name_l.as_bytes();
    let qb = query_l.as_bytes();
    if qb.len() < 3 || nb.len() < qb.len() {
        return false;
    }
    for swap_idx in 0..qb.len() - 1 {
        let mut matched = true;
        for i in 0..qb.len() {
            let expected = if i == swap_idx {
                qb[swap_idx + 1]
            } else if i == swap_idx + 1 {
                qb[swap_idx]
            } else {
                qb[i]
            };
            if nb[i] != expected {
                matched = false;
                break;
            }
        }
        if matched {
            return true;
        }
    }
    false
}

fn prefix_at_word_boundary(haystack_l: &str, needle_l: &str, separators: &str) -> bool {
    let mut prev_is_sep = false;
    for (idx, ch) in haystack_l.char_indices() {
        if prev_is_sep && haystack_l[idx..].starts_with(needle_l) {
            return true;
        }
        prev_is_sep = separators.contains(ch);
    }
    false
}

/// Inserts a selected slash/skill command into `current` without sending,
/// preserving trailing arguments cleanly without creating double spaces.
pub fn insert_slash_command(
    current: &str,
    trigger: &SlashTrigger,
    item: &SlashCommandItem,
) -> (String, usize) {
    let start = clamp_char_boundary(current, trigger.start_byte);
    let end = clamp_char_boundary(current, trigger.end_byte).max(start);

    let prefix = if !item.trigger.is_empty() {
        item.trigger.as_str()
    } else if trigger.mode == TriggerMode::Dollar {
        "$"
    } else {
        "/"
    };

    let before = &current[..start];
    let after = &current[end..];
    let needs_leading_space = trigger.mode == TriggerMode::Browse
        && !before.is_empty()
        && !before.ends_with([' ', '\t', '\r', '\n']);

    let after_trimmed = after.strip_prefix(' ').unwrap_or(after);

    let mut out = String::with_capacity(current.len() + item.name.len() + 4);
    out.push_str(before);
    if needs_leading_space {
        out.push(' ');
    }
    out.push_str(prefix);
    out.push_str(&item.name);
    out.push(' ');
    let caret = out.len();
    out.push_str(after_trimmed);
    (out, caret)
}

fn make_builtin(name: &str, description: &str, opens_in_terminal: bool) -> SlashCommandItem {
    SlashCommandItem {
        name: name.to_string(),
        description: description.to_string(),
        trigger: "/".to_string(),
        source: "builtin".to_string(),
        opens_in_terminal,
    }
}

const FORK_DESCRIPTION: &str =
    "Fork a fresh chat from the last reply without touching this session";

/// Offline built-in command catalog per agent (used when `multibotd` commands
/// have not arrived yet or as a fallback merged underneath daemon items).
/// `/secret` is Multibot's own, so every harness lists it and none of them ever receives it.
pub fn builtin_commands_for(agent: AgentKind) -> Vec<SlashCommandItem> {
    let mut commands = harness_commands_for(agent);
    if agent != AgentKind::Shell {
        commands.push(make_builtin(
            "secret",
            "Stage a masked API key or 1Password op:// secret into a private host file",
            false,
        ));
    }
    commands
}

fn harness_commands_for(agent: AgentKind) -> Vec<SlashCommandItem> {
    match agent {
        AgentKind::Shell => vec![],
        AgentKind::Claude => vec![
            make_builtin("rename", "Rename this chat session", false),
            make_builtin("fork", FORK_DESCRIPTION, false),
            make_builtin("usage-limits", USAGE_LIMITS_DESCRIPTION, false),
            make_builtin("clear", "Clear conversation and start fresh", false),
            make_builtin("plan", "Switch to or toggle Plan mode", false),
            make_builtin("compact", "Summarize conversation to free context", false),
            make_builtin("model", "Choose model", false),
            make_builtin("permissions", "Manage tool permission rules", false),
            make_builtin("login", "Sign in with Anthropic account", false),
            make_builtin("context", "Inspect context window usage", false),
            make_builtin("cost", "Show token and cost usage", false),
            make_builtin("review", "Review current changes", false),
            make_builtin("init", "Initialize CLAUDE.md project instructions", false),
            make_builtin("doctor", "Check Claude Code environment health", false),
            make_builtin("mcp", "Manage MCP servers", false),
            make_builtin("add-dir", "Add a working directory to the session", true),
            make_builtin("branch", "Inspect or switch git branches", true),
            make_builtin("btw", "Ask a quick side question", true),
            make_builtin("bug", "Report a bug", true),
            make_builtin("cd", "Change working directory", true),
            make_builtin("copy", "Copy latest output", true),
            make_builtin("diff", "Show current diff", true),
            make_builtin("exit", "Exit the CLI session", true),
            make_builtin("export", "Export conversation transcript", true),
            make_builtin("feedback", "Send feedback", true),
            make_builtin("help", "Show help", true),
            make_builtin("hooks", "Manage hooks", true),
            make_builtin("ide", "Connect IDE integration", true),
            make_builtin("keybindings", "Inspect CLI keybindings", true),
            make_builtin("logout", "Sign out", true),
            make_builtin("memory", "Edit session memory", true),
            make_builtin("plugin", "Manage plugins", true),
            make_builtin("resume", "Resume a prior session", true),
            make_builtin("rewind", "Rewind conversation turns", true),
            make_builtin("sandbox", "Configure sandbox settings", true),
            make_builtin("skills", "List available skills", true),
            make_builtin("status", "Show session status", true),
            make_builtin("tasks", "View background tasks", true),
            make_builtin("theme", "Change CLI theme", true),
            make_builtin("upgrade", "Upgrade Claude Code", true),
            make_builtin("voice", "Toggle voice mode", true),
            make_builtin("workflows", "Browse workflows", true),
        ],
        AgentKind::Codex => vec![
            make_builtin("rename", "Rename this chat session", false),
            make_builtin("fork", FORK_DESCRIPTION, false),
            make_builtin("usage-limits", USAGE_LIMITS_DESCRIPTION, false),
            make_builtin("clear", "Clear conversation and start fresh", false),
            make_builtin("plan", "Switch to or toggle Plan mode", false),
            make_builtin("compact", "Summarize conversation to free context", false),
            make_builtin("fast", "Toggle 1.5x fast mode", false),
            make_builtin("review", "Review current changes and find issues", false),
            make_builtin("diff", "Show git diff including untracked files", false),
            make_builtin("init", "Create AGENTS.md", false),
            make_builtin("recap", "Summarize current conversation", false),
            make_builtin("status", "Show session config and token usage", false),
            make_builtin("copy", "Copy latest output", false),
            make_builtin("export", "Export session transcript", false),
            make_builtin("cd", "Change working directory", false),
            make_builtin("pwd", "Print working directory", false),
            make_builtin("ps", "Show running processes", false),
            make_builtin("stop", "Stop active turn", false),
            make_builtin("exit", "Exit Codex session", false),
            make_builtin("model", "Choose Codex model", true),
            make_builtin("permissions", "Manage approval permissions", true),
            make_builtin("skills", "Browse Codex skills", true),
            make_builtin("mcp", "Manage MCP servers", true),
            make_builtin("memories", "Manage Codex memories", true),
            make_builtin("hooks", "Manage hooks", true),
            make_builtin("ide", "Connect IDE", true),
            make_builtin("new", "Start a new session", true),
            make_builtin("resume", "Resume a prior session", true),
            make_builtin("archive", "Archive session", true),
            make_builtin("delete", "Delete session", true),
            make_builtin("goal", "Run toward a goal", true),
            make_builtin("agents", "Inspect active agents", true),
            make_builtin("side", "Start side conversation", true),
            make_builtin("usage", "Show usage summary", true),
            make_builtin("personality", "Configure assistant style", true),
            make_builtin("subagents", "Inspect subagents", true),
        ],
        AgentKind::Pi => vec![
            make_builtin("rename", "Rename this chat session", false),
            make_builtin("fork", FORK_DESCRIPTION, false),
            make_builtin("usage-limits", USAGE_LIMITS_DESCRIPTION, false),
        ],
        AgentKind::Cursor => vec![make_builtin("fork", FORK_DESCRIPTION, false)],
        AgentKind::Antigravity => vec![
            make_builtin("rename", "Rename this chat session", false),
            make_builtin("fork", FORK_DESCRIPTION, false),
            make_builtin("usage-limits", USAGE_LIMITS_DESCRIPTION, false),
            make_builtin("clear", "Clear conversation and start fresh", false),
            make_builtin(
                "plan",
                "Plan complex work step by step before executing",
                false,
            ),
            make_builtin("compact", "Summarize conversation to free context", false),
            make_builtin(
                "goal",
                "Run thoroughly until the goal is fully achieved",
                false,
            ),
            make_builtin(
                "schedule",
                "Run an instruction on a schedule or timer",
                false,
            ),
            make_builtin("browser", "Browse the web or interact with web apps", false),
            make_builtin(
                "grill-me",
                "Align on a plan through an interactive interview",
                false,
            ),
            make_builtin(
                "teamwork",
                "Coordinate a team of agents on a large project",
                false,
            ),
            make_builtin(
                "learn",
                "Save a workflow or correction for future tasks",
                false,
            ),
            make_builtin(
                "boost",
                "Deep thinking, planning, and rigorous verification",
                false,
            ),
        ],
    }
}

/// Floats a composer popup (slash or mention picker) above its `relative()` composer
/// anchor, so opening it never resizes the composer or shifts the chat behind it.
pub(crate) fn composer_popup(picker: AnyElement) -> AnyElement {
    gpui_kit::deferred(
        div()
            .absolute()
            .bottom_full()
            .left_0()
            .right_0()
            .pb(px(8.0))
            .child(picker),
    )
    .into_any_element()
}

impl MultibotView {
    /// Opens the full command browser (`Ctrl+/`) anchored above the composer.
    pub(crate) fn open_slash_browser(&mut self, cx: &mut Context<Self>) {
        self.mention_picker_state.close();
        self.sync_room_harness(cx);
        let agent = self.active_composer_agent();
        let current = self.inputs.prompt_input.read(cx).value().to_string();
        let caret = current.len();
        self.slash_picker_state.open_browser(agent, &current, caret);
        cx.notify();
    }

    /// Counts the commands and skills in the composer text that is being sent. Quoted
    /// messages and mentions are someone else's words, so their chips never count.
    pub(crate) fn record_sent_slash_commands(&mut self, agent: AgentKind, cx: &mut Context<Self>) {
        let input = self.inputs.prompt_input.read(cx);
        let mut text = input.value().to_string();
        for span in input.tokens().iter() {
            if !span.token().id().starts_with(SKILL_TOKEN_PREFIX) {
                let range = span.range();
                let blank = " ".repeat(range.len());
                text.replace_range(range, &blank);
            }
        }
        let invoked = self.slash_picker_state.invoked_commands(&text, agent);
        self.record_slash_command_uses(invoked, cx);
    }

    /// Adds one use per name to the shared settings, this window's picker and `settings.json`.
    fn record_slash_command_uses(
        &mut self,
        names: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        let mut names = names.into_iter().peekable();
        if names.peek().is_none() {
            return;
        }
        // Only the counts change in the shared store, so this window's other settings never
        // overwrite a sibling's.
        let mut settings = cx
            .try_global::<SharedAppStore>()
            .map_or_else(|| self.settings.clone(), |store| store.settings.clone());
        let now_ms = now_unix_ms();
        for name in names {
            settings.record_slash_command_use(&name, now_ms);
        }
        self.settings.slash_command_usage = settings.slash_command_usage.clone();
        self.slash_picker_state.usage = settings.slash_command_usage.clone();
        if cx.has_global::<SharedAppStore>() {
            cx.global_mut::<SharedAppStore>()
                .settings
                .slash_command_usage = settings.slash_command_usage.clone();
        }
        let saved = match self.update_ui.settings_path_override.as_deref() {
            Some(path) => settings.save_to(path),
            None if self.is_disk_persistence_enabled(cx) => settings.save(),
            None => Ok(()),
        };
        if let Err(err) = saved {
            self.notice = Some(format!("Failed to save settings: {err}"));
        }
    }

    /// Inserts a picked slash/skill command into the composer WITHOUT sending.
    pub(crate) fn accept_slash_command(
        &mut self,
        item: SlashCommandItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trigger = self.slash_picker_state.trigger.clone();
        self.accept_slash_command_with_trigger(item, trigger, window, cx);
    }

    /// Inserts a picked slash/skill command using a pre-captured trigger span (preserved
    /// before `SlashPickerState::close()` clears `self.trigger` on keyboard `Tab`/`Enter`).
    pub(crate) fn accept_slash_command_with_trigger(
        &mut self,
        item: SlashCommandItem,
        trigger: Option<SlashTrigger>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (current, caret) = {
            let input = self.inputs.prompt_input.read(cx);
            let current = input.value().to_string();
            let caret = clamp_char_boundary(&current, input.cursor());
            (current, caret)
        };
        let mut trigger = trigger.unwrap_or(SlashTrigger {
            mode: TriggerMode::Browse,
            start_byte: current.len(),
            end_byte: current.len(),
            query: String::new(),
        });
        let end = clamp_char_boundary(&current, trigger.end_byte);
        if trigger.mode != TriggerMode::Browse
            && caret > end
            && !current[end..caret].chars().any(char::is_whitespace)
        {
            trigger.end_byte = caret;
        }
        let (next_text, caret) = insert_slash_command(&current, &trigger, &item);
        let mut start = clamp_char_boundary(&current, trigger.start_byte);
        let mut end = clamp_char_boundary(&current, trigger.end_byte).max(start);
        if current[end..].starts_with(' ') {
            end += 1;
        }
        let leading_space = next_text[start..caret].starts_with(' ');
        let label = next_text[start..caret].trim().to_string();
        let token = gpui_kit::component::input::InlineToken::new(
            format!("{SKILL_TOKEN_PREFIX}{}", item.name),
            label,
        );
        self.record_slash_command_uses([usage_key(&item.name)], cx);
        self.slash_picker_state.close();
        self.inputs.prompt_input.update(cx, |state, cx| {
            if leading_space {
                state.set_selected_range(start..start, cx);
                state.replace(" ", window, cx);
                start += 1;
                end += 1;
            }
            if state
                .replace_range_with_token(start..end, token, window, cx)
                .is_ok()
            {
                state.replace(" ", window, cx);
            }
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Anchored `/` and `$` command autocomplete popover above the chat composer.
    pub(crate) fn render_slash_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.slash_picker_state.is_open() {
            return None;
        }

        let mode = self
            .slash_picker_state
            .trigger
            .as_ref()
            .map(|t| t.mode)
            .unwrap_or(TriggerMode::Browse);
        let mode_label = match mode {
            TriggerMode::Slash => "/ Commands",
            TriggerMode::Dollar => "$ Codex Skills",
            TriggerMode::Browse => "Commands · Ctrl+/",
        };
        let agent = self.slash_picker_state.agent;

        let mut list = v_flex().p_1p5().gap_0p5();
        if self.slash_picker_state.filtered.is_empty() {
            let empty_copy = if mode == TriggerMode::Dollar {
                "No Codex skills discovered yet."
            } else {
                "No matching commands."
            };
            list = list.child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(empty_copy),
            );
        } else {
            let start = self.slash_picker_state.scroll_top;
            let end = (start + VISIBLE_ROWS).min(self.slash_picker_state.filtered.len());
            for idx in start..end {
                let item = &self.slash_picker_state.filtered[idx];
                let selected = idx == self.slash_picker_state.selected;
                let item_clone = item.clone();
                let token = format!("{}{}", item.trigger, item.name);
                let show_source = !item.source.is_empty() && item.source != "builtin";

                list = list.child(
                    div()
                        .id(SharedString::from(format!("slash-item-{idx}")))
                        .role(Role::Button)
                        .test_support()
                        .w_full()
                        .px_3()
                        .py_1p5()
                        .rounded(RADIUS_ROW)
                        .bg(if selected {
                            theme::bg_active_row()
                        } else {
                            theme::bg_surface()
                        })
                        .hover(|s| s.bg(theme::bg_hover()))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.accept_slash_command(item_clone.clone(), window, cx);
                            }),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(theme::text_primary())
                                                .child(token),
                                        )
                                        .when(show_source, |el| {
                                            el.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(RADIUS_CHIP)
                                                    .bg(theme::bg_hover())
                                                    .text_xs()
                                                    .text_color(theme::text_muted())
                                                    .child(item.source.clone()),
                                            )
                                        })
                                        .when(item.opens_in_terminal, |el| {
                                            el.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(RADIUS_CHIP)
                                                    .bg(theme::bg_hover())
                                                    .text_xs()
                                                    .text_color(theme::accent_amber())
                                                    .child("terminal"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .truncate()
                                        .child(item.description.clone()),
                                ),
                        ),
                );
            }
        }

        Some(
            div()
                .id("slash-picker")
                .test_support()
                .w_full()
                .child(
                    v_flex()
                        .id("slash-picker-popover")
                        .w_full()
                        .max_h(px(320.0))
                        .rounded(RADIUS_MODAL)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .shadow_lg()
                        .occlude()
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .w_full()
                                .px_3p5()
                                .py_2()
                                .justify_between()
                                .items_center()
                                .border_b_1()
                                .border_color(theme::border_subtle())
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_primary())
                                                .child(mode_label),
                                        )
                                        .child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded(RADIUS_CHIP)
                                                .bg(theme::bg_hover())
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child(format!(
                                                    "{} {}",
                                                    agent.glyph(),
                                                    agent.label()
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child("Up/Down select · Tab/Enter insert · Esc close"),
                                ),
                        )
                        .child(list),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_skills_are_linked_only_in_prose() {
        let text = "/commit then /poteto-mode and /foo_bar, café /plan.";
        let labels: Vec<_> = skill_ranges(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(labels, ["/commit", "/poteto-mode", "/foo_bar", "/plan"]);
        assert_eq!(
            render_skills("/foo_bar"),
            "[/foo_bar](multibot-skill://foo_bar)"
        );
        for text in [
            "https://example.com/foo/bar http://example.com/plan",
            "`/plan` and `` `/commit` ``",
            "```rust\n/plan\n```",
            "~~~\n/plan\n~~~",
            "````\n```\n/plan\n````",
            "`multiline\n/plan`",
            "[label /plan](https://example.com/foo/bar)",
            "[label]( /plan)",
            "    /plan\n\t/commit",
            "\\/plan /usr/bin foo/plan //host/path",
        ] {
            assert!(skill_ranges(text).is_empty(), "{text:?}");
            assert_eq!(render_skills(text), text);
        }
        let text = "`/plan` /commit\n~~~\n/foo_bar\n~~~\n/poteto-mode";
        assert_eq!(
            skill_ranges(text)
                .into_iter()
                .map(|r| &text[r])
                .collect::<Vec<_>>(),
            ["/commit", "/poteto-mode"]
        );
        let once = render_skills("/plan");
        assert_eq!(render_skills(&once), once);
    }

    #[test]
    fn trigger_detection_gates_slash_and_dollar_by_agent() {
        // `/` at start works for all agents.
        for agent in [AgentKind::Claude, AgentKind::Antigravity, AgentKind::Codex] {
            let t = detect_trigger("/pl", 3, agent).expect("/ at start triggers");
            assert_eq!(t.mode, TriggerMode::Slash);
            assert_eq!(t.start_byte, 0);
            assert_eq!(t.end_byte, 3);
            assert_eq!(t.query, "pl");
        }

        // `/` mid-message works for all agents.
        assert!(detect_trigger("please /plan", 12, AgentKind::Claude).is_some());
        assert!(detect_trigger("please /plan", 12, AgentKind::Antigravity).is_some());
        assert!(detect_trigger("please /plan", 12, AgentKind::Codex).is_some());

        // `$` ONLY triggers for Codex skills (rejected for Claude & Antigravity).
        let codex_skill = detect_trigger("run $ver", 8, AgentKind::Codex).expect("codex $ skill");
        assert_eq!(codex_skill.mode, TriggerMode::Dollar);
        assert_eq!(codex_skill.query, "ver");
        assert!(detect_trigger("$ver", 4, AgentKind::Claude).is_none());
        assert!(detect_trigger("$ver", 4, AgentKind::Antigravity).is_none());
    }

    #[test]
    fn fuzzy_prefix_scoring_tiers() {
        assert_eq!(score_command("plan", "Plan mode", "plan"), Some(0));
        assert_eq!(score_command("plan", "Plan mode", "pl"), Some(1));
        assert_eq!(
            score_command("verify-multibot", "Verify app", "verfiy"),
            Some(2)
        );
        assert_eq!(score_command("grill-me", "Interview", "me"), Some(2));
        assert_eq!(score_command("compact", "Summarize", "mpa"), Some(3));
        assert_eq!(score_command("cost", "Show token usage", "tok"), Some(4));
        assert_eq!(score_command("compact", "Summarize", "cpt"), Some(5));
        assert_eq!(score_command("plan", "Plan mode", "zzz"), None);
    }

    const DAY_MS: i64 = 24 * 60 * 60 * 1000;

    fn picker_with(commands: &[&str], usage: &[(&str, u32, i64)]) -> SlashPickerState {
        let now_ms = now_unix_ms();
        let mut picker = SlashPickerState {
            usage: usage
                .iter()
                .map(|(name, count, age_days)| {
                    let usage = SlashCommandUsage {
                        count: *count,
                        last_used_ms: now_ms - age_days * DAY_MS,
                    };
                    (name.to_string(), usage)
                })
                .collect(),
            ..Default::default()
        };
        picker.set_daemon_commands(
            AgentKind::Cursor,
            commands
                .iter()
                .map(|name| make_builtin(name, "", false))
                .collect(),
        );
        picker
    }

    fn ranked(picker: &mut SlashPickerState, text: &str) -> Vec<String> {
        picker.sync_from_composer(text, text.len(), AgentKind::Cursor);
        picker.filtered.iter().map(|i| i.name.clone()).collect()
    }

    #[test]
    fn habit_beats_one_recent_pick_but_never_match_quality() {
        let mut picker = picker_with(
            &["poteto-help", "poteto-mode"],
            &[("poteto-mode", 10, 6), ("poteto-help", 1, 0)],
        );
        assert_eq!(ranked(&mut picker, "/pot"), ["poteto-mode", "poteto-help"]);
        assert_eq!(ranked(&mut picker, "/poteto-h")[0], "poteto-help");
        assert_eq!(ranked(&mut picker, "/poteto-help")[0], "poteto-help");
    }

    #[test]
    fn unused_commands_stay_alphabetical_below_used_ones() {
        let mut picker = picker_with(
            &["delta", "Bravo", "zulu", "alpha", "yankee", "charlie"],
            &[("zulu", 2, 400), ("yankee", 2, 500)],
        );
        // Zulu and Yankee tie on score, so the later use wins.
        assert_eq!(
            ranked(&mut picker, "/"),
            ["zulu", "yankee", "alpha", "Bravo", "charlie", "delta", "fork", "secret"]
        );
    }

    #[test]
    fn plugin_prefixed_names_share_the_bare_names_habit() {
        let mut picker = picker_with(
            &["pstack:poteto-help", "pstack:poteto-mode"],
            &[("poteto-mode", 3, 0)],
        );
        assert_eq!(ranked(&mut picker, "/pot")[0], "pstack:poteto-mode");
    }

    #[test]
    fn a_new_query_highlights_the_best_match_not_the_old_row() {
        let mut picker = picker_with(&["plan", "plan-review"], &[("plan-review", 5, 0)]);
        assert_eq!(ranked(&mut picker, "/")[0], "plan-review");
        assert_eq!(ranked(&mut picker, "/plan")[0], "plan");
        assert_eq!(picker.selected, 0);

        // Repeating the same query, or a late catalog, keeps the row the user moved to.
        picker.handle_key("down");
        ranked(&mut picker, "/plan");
        assert_eq!(picker.selected, 1);
        let commands = picker.daemon_commands.clone();
        picker.set_daemon_commands(AgentKind::Cursor, commands);
        assert_eq!(picker.selected, 1);

        picker.close();
        ranked(&mut picker, "/plan");
        assert_eq!(picker.selected, 0);
    }

    #[test]
    fn invoked_commands_are_known_names_counted_once() {
        let picker = picker_with(&["pstack:poteto-mode", "unslop"], &[]);
        let invoked = |text: &str| {
            picker
                .invoked_commands(text, AgentKind::Cursor)
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            invoked("/poteto-mode: fix it, /pstack:poteto-mode then /Unslop"),
            ["poteto-mode", "unslop"]
        );
        assert!(invoked("look in /tmp and /unslop/file, `/unslop`, $unslop").is_empty());

        let mut codex = SlashPickerState::default();
        let mut skill = make_builtin("verify", "", false);
        skill.trigger = "$".into();
        codex.set_daemon_commands(AgentKind::Codex, vec![skill]);
        assert_eq!(
            codex.invoked_commands("$verify $HOME", AgentKind::Codex),
            BTreeSet::from(["verify".to_string()])
        );
    }

    #[test]
    fn offline_fallback_builtins_and_daemon_merging() {
        for agent in [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Pi,
            AgentKind::Antigravity,
        ] {
            let catalog = builtin_commands_for(agent);
            let rename = catalog
                .iter()
                .find(|c| c.name == "rename")
                .unwrap_or_else(|| panic!("{agent:?} offline fallback lacks /rename"));
            assert_eq!(rename.trigger, "/");
            assert_eq!(rename.source, "builtin");
            assert!(!rename.opens_in_terminal, "{agent:?} /rename stays live");
            assert!(
                catalog.iter().any(|c| c.name == "usage-limits"),
                "{agent:?}"
            );
        }
        for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity] {
            let catalog = builtin_commands_for(agent);
            let names: Vec<&str> = catalog.iter().map(|c| c.name.as_str()).collect();
            assert!(names.contains(&"clear"));
            assert!(names.contains(&"plan"));
        }
        // `/fork` and `/secret` are Multibot's own commands, so every agent has them and a shell does not.
        for agent in [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Pi,
            AgentKind::Antigravity,
            AgentKind::Cursor,
        ] {
            let catalog = builtin_commands_for(agent);
            let secret = catalog.iter().find(|c| c.name == "secret");
            assert!(secret.is_some_and(|c| !c.opens_in_terminal), "{agent:?}");
            let forks: Vec<_> = catalog.iter().filter(|c| c.name == "fork").collect();
            assert_eq!(forks.len(), 1, "{agent:?}");
            assert!(!forks[0].opens_in_terminal, "{agent:?}");
        }
        assert!(builtin_commands_for(AgentKind::Shell).is_empty());

        // Antigravity specific builtins present offline.
        let agy_names: Vec<String> = builtin_commands_for(AgentKind::Antigravity)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert!(agy_names.contains(&"grill-me".to_string()));
        assert!(agy_names.contains(&"teamwork".to_string()));

        // Daemon commands override builtins without duplicates, and Codex `$` filters to `$` skills.
        let mut picker = SlashPickerState::default();
        picker.set_daemon_commands(
            AgentKind::Codex,
            vec![
                SlashCommandItem {
                    name: "plan".into(),
                    description: "Custom daemon plan".into(),
                    trigger: "/".into(),
                    source: "project".into(),
                    opens_in_terminal: false,
                },
                SlashCommandItem {
                    name: "verify-multibot".into(),
                    description: "Run verify suite".into(),
                    trigger: "$".into(),
                    source: "skill".into(),
                    opens_in_terminal: false,
                },
            ],
        );

        let slash_items = picker.effective_catalog(AgentKind::Codex, TriggerMode::Slash);
        let plan_matches: Vec<&SlashCommandItem> =
            slash_items.iter().filter(|i| i.name == "plan").collect();
        assert_eq!(plan_matches.len(), 1);
        assert_eq!(plan_matches[0].description, "Custom daemon plan");

        let dollar_items = picker.effective_catalog(AgentKind::Codex, TriggerMode::Dollar);
        assert_eq!(dollar_items.len(), 1);
        assert_eq!(dollar_items[0].name, "verify-multibot");
        assert_eq!(dollar_items[0].trigger, "$");
    }

    #[test]
    fn keyboard_navigation_accepts_without_sending_and_escapes() {
        let mut picker = SlashPickerState::default();
        picker.sync_from_composer("/re", 3, AgentKind::Claude);
        assert!(picker.is_open());
        assert!(picker.filtered.len() >= 2);
        let first_name = picker.filtered[0].name.clone();
        let second_name = picker.filtered[1].name.clone();

        assert_eq!(picker.handle_key("down"), SlashKeyOutcome::Moved);
        assert_eq!(picker.selected, 1);

        assert_eq!(picker.handle_key("up"), SlashKeyOutcome::Moved);
        assert_eq!(picker.selected, 0);

        // Up from 0 wraps to last.
        assert_eq!(picker.handle_key("up"), SlashKeyOutcome::Moved);
        assert_eq!(picker.selected, picker.filtered.len() - 1);

        // Move back to index 1 and accept via Tab (without sending), preserving trigger span.
        picker.selected = 1;
        match picker.handle_key("tab") {
            SlashKeyOutcome::Accepted(item, trig) => {
                assert_eq!(item.name, second_name);
                let trig =
                    trig.expect("accepted outcome must preserve SlashTrigger before close()");
                assert_eq!(
                    (trig.start_byte, trig.end_byte, trig.query.as_str()),
                    (0, 3, "re")
                );
            }
            other => panic!("expected Accepted, got {other:?}"),
        }
        assert!(!picker.is_open());
        assert!(picker.trigger.is_none());

        // Reopen and close via Escape.
        picker.sync_from_composer("/re", 3, AgentKind::Claude);
        assert!(picker.is_open());
        assert_ne!(first_name, second_name);
        assert_eq!(picker.handle_key("escape"), SlashKeyOutcome::Closed);
        assert!(!picker.is_open());
    }

    #[test]
    fn insert_slash_command_preserves_trailing_args_and_codex_dollar_trigger() {
        let trig = detect_trigger("/pl arg1 arg2", 3, AgentKind::Claude).unwrap();
        let item = make_builtin("plan", "Plan mode", false);
        let (out, caret) = insert_slash_command("/pl arg1 arg2", &trig, &item);
        assert_eq!(out, "/plan arg1 arg2");
        assert_eq!(caret, 6);

        let skill_trig = detect_trigger("please $ver now", 11, AgentKind::Codex).unwrap();
        let skill_item = SlashCommandItem {
            name: "verify-multibot".into(),
            description: "Verify".into(),
            trigger: "$".into(),
            source: "skill".into(),
            opens_in_terminal: false,
        };
        let (out2, caret2) = insert_slash_command("please $ver now", &skill_trig, &skill_item);
        assert_eq!(out2, "please $verify-multibot now");
        assert_eq!(caret2, "please $verify-multibot ".len());

        // Browse mode mid-text adds separating space when needed.
        let browse_trig = SlashTrigger {
            mode: TriggerMode::Browse,
            start_byte: 5,
            end_byte: 5,
            query: String::new(),
        };
        let (out3, caret3) = insert_slash_command("hello", &browse_trig, &item);
        assert_eq!(out3, "hello /plan ");
        assert_eq!(caret3, out3.len());
    }

    #[test]
    fn score_command_matches_first_word_of_description() {
        assert_eq!(
            score_command("compact", "Summarize conversation to free context", "summ"),
            Some(4)
        );
        assert_eq!(score_command("model", "Choose model", "cho"), Some(4));
        assert_eq!(
            score_command("permissions", "Manage tool permission rules", "man"),
            Some(4)
        );
        assert_eq!(
            score_command("cost", "Show token and cost usage", "sho"),
            Some(4)
        );
    }

    #[test]
    fn browse_mode_replaces_only_typed_filter_and_clamps_scroll_top() {
        // 1. Empty composer Ctrl+/ -> type "pl" -> Enter -> "/plan " (no leftover "pl")
        let mut picker = SlashPickerState::default();
        picker.open_browser(AgentKind::Claude, "", 0);
        assert_eq!(picker.browse_anchor_byte, Some(0));
        picker.sync_from_composer("pl", 2, AgentKind::Claude);
        let SlashKeyOutcome::Accepted(item, captured_trig) = picker.handle_key("enter") else {
            panic!("expected accepted plan command");
        };
        assert_eq!(item.name, "plan");
        let trig = captured_trig.expect("handle_key must return captured trigger before close()");
        assert_eq!(
            (trig.start_byte, trig.end_byte, trig.query.as_str()),
            (0, 2, "pl")
        );
        let (out, caret) = insert_slash_command("pl", &trig, &item);
        assert_eq!(out, "/plan ");
        assert_eq!(caret, 6);

        // 2. Prefixed composer "hello " -> Ctrl+/ -> type "pl" -> Enter -> "hello /plan "
        picker.open_browser(AgentKind::Claude, "hello ", 6);
        assert_eq!(picker.browse_anchor_byte, Some(6));
        picker.sync_from_composer("hello pl", 8, AgentKind::Claude);
        let SlashKeyOutcome::Accepted(item2, captured_trig2) = picker.handle_key("enter") else {
            panic!("expected accepted plan command");
        };
        assert_eq!(item2.name, "plan");
        let trig2 = captured_trig2.expect("handle_key must return captured browse trigger");
        assert_eq!(
            (trig2.start_byte, trig2.end_byte, trig2.query.as_str()),
            (6, 8, "pl")
        );
        let (out2, caret2) = insert_slash_command("hello pl", &trig2, &item2);
        assert_eq!(out2, "hello /plan ");
        assert_eq!(caret2, "hello /plan ".len());

        // 3. Backspacing past anchor closes browse mode cleanly.
        picker.open_browser(AgentKind::Claude, "hello ", 6);
        picker.sync_from_composer("hello", 5, AgentKind::Claude);
        assert!(!picker.is_open());

        // 4. Shrinking filtered list clamps scroll_top so full visible window is shown.
        picker.open_browser(AgentKind::Claude, "", 0);
        picker.scroll_top = 20;
        picker.selected = 22;
        picker.sync_from_composer("re", 2, AgentKind::Claude);
        assert!(
            picker.scroll_top <= picker.filtered.len().saturating_sub(VISIBLE_ROWS),
            "scroll_top {} exceeded max {}",
            picker.scroll_top,
            picker.filtered.len().saturating_sub(VISIBLE_ROWS)
        );
    }
}

#[cfg(test)]
mod mid_sentence_tests {
    use super::*;

    #[test]
    fn slash_triggers_after_all_composer_whitespace_but_not_in_urls_or_paths() {
        for agent in [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Antigravity,
            AgentKind::Pi,
            AgentKind::Cursor,
        ] {
            for space in [' ', '\t', '\r', '\n'] {
                let text = format!("please{space}/pot");
                let trigger = detect_trigger(&text, text.len(), agent).unwrap();
                assert_eq!(trigger.start_byte, 7);
                assert_eq!(trigger.query, "pot");
            }
            for text in [
                "https://example.com/foo",
                "crates/multibotd/src",
                "please https://example.com/foo",
                "see crates/foo/bar",
            ] {
                assert!(
                    detect_trigger(text, text.len(), agent).is_none(),
                    "{agent:?}: {text}"
                );
            }
        }
    }

    #[test]
    fn codex_mid_sentence_slash_discovers_plugin_skills_and_replaces_only_trigger() {
        let mut picker = SlashPickerState::default();
        picker.set_daemon_commands(
            AgentKind::Codex,
            ["pstack", "poteto-mode"]
                .into_iter()
                .map(|name| SlashCommandItem {
                    name: name.into(),
                    description: "Plugin skill".into(),
                    trigger: "$".into(),
                    source: "plugin".into(),
                    opens_in_terminal: false,
                })
                .collect(),
        );
        for name in ["pstack", "poteto-mode"] {
            let text = format!("é please /{name} then continue");
            let caret = text.find(" then").unwrap();
            picker.sync_from_composer(&text, caret, AgentKind::Codex);
            assert!(picker.filtered.iter().any(|item| item.name == name));
            match picker.handle_key("tab") {
                SlashKeyOutcome::Accepted(item, Some(trigger)) => {
                    let (out, _) = insert_slash_command(&text, &trigger, &item);
                    assert_eq!(out, format!("é please ${name} then continue"));
                }
                other => panic!("Expected plugin skill, got {other:?}"),
            }
        }
        picker.sync_from_composer("please /plan", 12, AgentKind::Codex);
        assert!(picker.filtered.iter().any(|item| item.name == "plan"));
    }
}
