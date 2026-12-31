use serde::{Deserialize, Serialize};

mod model_family;
mod secrets;
pub use model_family::{
    is_newer_model, model_family, strip_antigravity_effort_suffix, upgrade_model_choice,
    upgrade_model_id,
};
pub use secrets::{SecretInput, StagedSecretRef, is_valid_op_ref, is_valid_secret_name};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_BROWSER_RESULT_BYTES: usize = 2 * 1024 * 1024;
/// Largest `HostHelperReply` line a laptop may send. The hub holds a reply in memory on its way to
/// the caller and has to stay under 10 MB.
pub const MAX_HOST_HELPER_REPLY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum BrowserCommand {
    Navigate {
        url: String,
    },
    Tabs,
    ActivateTab {
        target_id: String,
    },
    Eval {
        expression: String,
    },
    ReadText,
    Click {
        selector: String,
    },
    Type {
        selector: String,
        text: String,
    },
    Screenshot,
    RawCdp {
        method: String,
        params: serde_json::Value,
    },
    /// Opens a tab (default `about:blank`) and makes it the session's active tab.
    NewTab {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    CloseTab {
        target_id: String,
    },
}

/// One screenshot attached to a `VoiceTurn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceTurnImage {
    pub media_type: String,
    pub data_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTarget {
    pub target_id: String,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub active: bool,
    /// A tab a person opened in the shared VPS Computer Chrome. Agents may read it but never
    /// close, evict or reap it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub human: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum BrowserResponse {
    Tabs { tabs: Vec<BrowserTarget> },
    Value { value: serde_json::Value },
    Error { message: String },
}

/// One Windows host diagnostic, run only by a daemon started with its host helper enabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum HostHelperCommand {
    /// Hostname, OS, architecture, daemon version, pid and uptime.
    Status,
    /// Runs PowerShell on Windows and `sh` elsewhere.
    Shell {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
    /// Lists processes. `sort` is `memory` (default), `cpu` or `name`.
    Ps {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Reads a text file. `grep` filters lines first, then `tail` keeps the last ones.
    Read {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grep: Option<String>,
    },
    Ls {
        path: String,
    },
    /// Reads the clipboard, or replaces it when `set` is present.
    Clip {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set: Option<String>,
    },
    /// Captures the primary screen as a base64 PNG, or as a JPEG, smaller if needed, when
    /// the PNG is too large to send. `width` and `height` are those of the image.
    Screenshot,
    Notify {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// Lists the chats of this laptop as `{"sessions": [SessionSummary, ...]}`.
    ///
    /// The two session commands are ordinary cross-session messaging, not diagnostics. Only the
    /// laptop's bridge answers them, whether or not the host helper is enabled.
    SessionsList,
    /// Delivers `text` to the chat `target`, an id or a title on this laptop. `from` is the
    /// sender with its host, and `depth` is its hop in the cross-session chain.
    SessionsSend {
        from: String,
        target: String,
        text: String,
        depth: u8,
    },
}

/// The form machine names are stored and compared in, so `VALP1GEN7` and `valp1gen7` are the same.
pub fn normalize_machine_name(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The name this computer has on every server its bridge connects to. The desktop and the daemon
/// both take it from here, so `<machine>:<session id>` always finds its way back.
pub fn local_machine_name() -> String {
    let variable = |name| std::env::var(name).ok();
    [
        variable("COMPUTERNAME"),
        variable("HOSTNAME"),
        std::fs::read_to_string("/etc/hostname").ok(),
    ]
    .into_iter()
    .flatten()
    .map(|name| normalize_machine_name(&name))
    .find(|name| !name.is_empty())
    .unwrap_or_else(|| "localhost".into())
}

/// Build version embedded at compile time via `MULTIBOT_BUILD_VERSION` (injected by CI for
/// versioned GitHub Releases), falling back to `CARGO_PKG_VERSION` for local dev builds.
pub fn build_version() -> &'static str {
    option_env!("MULTIBOT_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<PermissionLevel>,
}

impl SessionOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Program behind a Shell session on `This PC`. Sent as the `SessionOptions` model when spawning,
/// then kept in the session's `source_path`, which is the only record of it afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalWindowsShell {
    #[default]
    Pwsh,
    Cmd,
}

impl LocalWindowsShell {
    pub const ALL: [Self; 2] = [Self::Pwsh, Self::Cmd];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Pwsh => "pwsh",
            Self::Cmd => "cmd",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pwsh => "PowerShell",
            Self::Cmd => "CMD",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shell| shell.id() == id)
    }

    /// `win-shell:<id>:<session id>`, the local counterpart of `tmux:<session id>`.
    pub fn source_path(self, session_id: &str) -> String {
        format!("win-shell:{}:{session_id}", self.id())
    }

    pub fn from_source_path(source_path: &str) -> Option<Self> {
        let (id, _) = source_path.strip_prefix("win-shell:")?.split_once(':')?;
        Self::from_id(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffortLevel {
    Low,
    Medium,
    High,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionLevel {
    Ask,
    Auto,
    FullAccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Claude,
    Antigravity,
    Codex,
    Shell,
    Pi,
    Cursor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessCapabilities {
    pub model: bool,
    pub effort: bool,
    pub max_effort: bool,
    pub permission: bool,
}

impl AgentKind {
    pub const fn capabilities(self) -> HarnessCapabilities {
        match self {
            Self::Claude | Self::Codex | Self::Antigravity | Self::Pi => HarnessCapabilities {
                model: true,
                effort: true,
                max_effort: true,
                permission: true,
            },
            Self::Cursor => HarnessCapabilities {
                model: false,
                effort: false,
                max_effort: false,
                permission: true,
            },
            Self::Shell => HarnessCapabilities {
                model: false,
                effort: false,
                max_effort: false,
                permission: false,
            },
        }
    }

    pub fn carry_options_to(self, options: &SessionOptions) -> (SessionOptions, Vec<&'static str>) {
        let caps = self.capabilities();
        let mut carried = options.clone();
        let mut dropped = Vec::new();
        if !caps.model {
            carried.model = None;
        }
        if (!caps.effort || (!caps.max_effort && carried.effort == Some(EffortLevel::Max)))
            && carried.effort.take().is_some()
        {
            dropped.push("Effort");
        }
        if !caps.permission
            && carried
                .permission
                .take()
                .is_some_and(|p| p != PermissionLevel::FullAccess)
        {
            dropped.push("Permission");
        }
        (carried, dropped)
    }

    /// Harnesses whose transcripts Multibot can roll back to before a sent message.
    pub fn supports_rewind(self) -> bool {
        matches!(self, Self::Claude | Self::Antigravity | Self::Codex)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
            Self::Codex => "Codex",
            Self::Shell => "Shell",
            Self::Pi => "Pi",
            Self::Cursor => "Cursor",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Self::Claude => "✳",
            Self::Antigravity => "◈",
            Self::Codex => "⬡",
            Self::Shell => ">_",
            Self::Pi => "π",
            Self::Cursor => "➤",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessChoice {
    pub agent: AgentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub label: String,
}

impl HarnessChoice {
    pub fn defaults() -> Vec<Self> {
        [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Antigravity,
            AgentKind::Pi,
            AgentKind::Cursor,
        ]
        .into_iter()
        .map(|agent| Self {
            agent,
            model: None,
            label: agent.label().into(),
        })
        .collect()
    }
}

/// One selectable model offered by a provider harness on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub agent: AgentKind,
    pub id: String,
    pub label: String,
    /// The model the host itself is configured to run, so a composer can highlight it
    /// instead of guessing from list order.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
}

/// The CLI version a host runs for one harness, plus the newest published one when known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliVersionInfo {
    pub installed: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
}

/// How long a subscription quota window lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaWindowKind {
    FiveHour,
    Weekly,
    #[serde(other)]
    Other,
}

/// How much of one subscription quota window is used and left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub label: String,
    pub window_kind: QuotaWindowKind,
    pub used_percent: f32,
    pub remaining_percent: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<u64>,
    /// What the provider printed when its reset time could not be read as a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_text: Option<String>,
    /// Set when this window was read earlier than the snapshot that carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at_ms: Option<u64>,
}

impl QuotaWindow {
    pub fn from_used(
        label: impl Into<String>,
        window_kind: QuotaWindowKind,
        used_percent: f32,
        resets_at_ms: Option<u64>,
    ) -> Self {
        let used_percent = used_percent.clamp(0.0, 100.0);
        Self {
            label: label.into(),
            window_kind,
            used_percent,
            remaining_percent: 100.0 - used_percent,
            resets_at_ms,
            resets_text: None,
            read_at_ms: None,
        }
    }

    /// The window at `now_ms`. Once its reset time has passed, the old percentage is wrong, so the
    /// window reads as full again.
    pub fn as_of(mut self, now_ms: u64) -> Self {
        if self.resets_at_ms.is_some_and(|at| at <= now_ms) {
            self.used_percent = 0.0;
            self.remaining_percent = 100.0;
            self.resets_at_ms = None;
            self.resets_text = Some("Reset since the last reading".into());
        }
        self
    }
}

/// One subscription quota pool as a single host last read it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuotaSnapshot {
    pub agent: AgentKind,
    pub pool_label: String,
    /// Hash of a non-secret account id, equal on every host signed in to that account. `None`
    /// means the host cannot tell which account it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    #[serde(default)]
    pub windows: Vec<QuotaWindow>,
    /// When the provider reported these numbers, not when the host was asked. `0` means never.
    pub updated_at_ms: u64,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The first standalone `MAJOR.MINOR.PATCH` in `raw`, with an optional `v` prefix.
fn semver_triplet(raw: &str) -> Option<(u64, u64, u64)> {
    raw.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .find_map(|token| {
            let token = token.trim_end_matches('.');
            let mut parts = token.strip_prefix(['v', 'V']).unwrap_or(token).split('.');
            let triplet: (u64, u64, u64) = (
                parts.next()?.parse().ok()?,
                parts.next()?.parse().ok()?,
                parts.next()?.parse().ok()?,
            );
            parts.next().is_none().then_some(triplet)
        })
}

/// Extracts the clean `MAJOR.MINOR.PATCH` from a CLI's `--version` output.
pub fn parse_cli_version(raw: &str) -> Option<String> {
    let (major, minor, patch) = semver_triplet(raw)?;
    Some(format!("{major}.{minor}.{patch}"))
}

/// True only when both versions parse and `candidate` is strictly newer than `installed`.
pub fn is_newer_semver(installed: &str, candidate: &str) -> bool {
    match (semver_triplet(installed), semver_triplet(candidate)) {
        (Some(installed), Some(candidate)) => candidate > installed,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverTurn {
    pub role: MessageRole,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverContext {
    pub turns: Vec<HandoverTurn>,
}

impl HandoverContext {
    pub fn from_messages(messages: &[ChatMessage]) -> Self {
        let mut remaining = 16_000;
        let mut turns = Vec::new();
        for message in messages
            .iter()
            .rev()
            .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
            .take(24)
        {
            let text: String = Self::visible_text(message).chars().take(remaining.min(4000)).collect();
            remaining -= text.chars().count();
            if !text.is_empty() {
                turns.push(HandoverTurn {
                    role: message.role,
                    text,
                });
            }
            if remaining == 0 {
                break;
            }
        }
        turns.reverse();
        Self { turns }
    }

    /// The conversation up to its last assistant reply, so a fork never carries a question
    /// nobody has answered. Keeps every message while there is no reply yet.
    pub fn from_messages_up_to_last_assistant(messages: &[ChatMessage]) -> Self {
        let end = messages
            .iter()
            .rposition(|m| {
                m.role == MessageRole::Assistant && !Self::visible_text(m).trim().is_empty()
            })
            .map_or(messages.len(), |last| last + 1);
        Self::from_messages(&messages[..end])
    }

    fn visible_text(message: &ChatMessage) -> std::borrow::Cow<'_, str> {
        if !message.text.is_empty() {
            return message.text.as_str().into();
        }
        message
            .blocks
            .iter()
            .filter_map(|b| match b {
                MessageBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Running,
    #[default]
    Completed,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DiffBlock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub added: u32,
    #[serde(default)]
    pub removed: u32,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default)]
    pub truncated_lines: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    #[serde(default)]
    pub status: TodoStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PromptOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PromptQuestion {
    pub question: String,
    #[serde(default)]
    pub header: String,
    #[serde(default, alias = "multiSelect")]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<PromptOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessageBlock {
    Text {
        text: String,
    },
    ToolUse {
        #[serde(default)]
        call_id: String,
        name: String,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        detail: String,
        #[serde(default)]
        status: ToolStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<DiffBlock>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },
    Image {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_path: Option<String>,
        #[serde(default)]
        alt: String,
    },
    QuestionPrompt {
        prompt_id: String,
        #[serde(default)]
        provider: String,
        #[serde(default)]
        questions: Vec<PromptQuestion>,
    },
}

fn default_slash_trigger() -> String {
    "/".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommandItem {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_slash_trigger")]
    pub trigger: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub opens_in_terminal: bool,
}

impl Default for SlashCommandItem {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            trigger: default_slash_trigger(),
            source: String::new(),
            opens_in_terminal: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub message_id: String,
    pub byte_offset: u64,
    pub snippet: String,
    pub role: MessageRole,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SubworkerInfo {
    pub pid: u32,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "behavior", rename_all = "snake_case")]
pub enum PermissionDecision {
    AllowOnce,
    AllowForSession,
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPrompt {
    pub session_id: String,
    pub request_id: String,
    pub agent: AgentKind,
    pub tool_name: String,
    /// Human-readable command or target summary.
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Claude supplied permission suggestions suitable for session approval.
    #[serde(default)]
    pub can_allow_for_session: bool,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOrigin {
    #[default]
    Human,
    CrossSession,
    System,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscalationSignal {
    Notify,
    Silent,
}

/// Another host the user configured, which this daemon may reach over the passwordless SSH the
/// user already has. Desktop shares these so `multibotd sessions` can find a chat running on a
/// peer VPS instead of reporting it offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerHost {
    pub name: String,
    pub hostname: String,
    pub user: String,
    #[serde(default = "default_peer_ssh_port")]
    pub port: u16,
    /// The key file `ssh` needs for this host. Only the daemon next to the desktop gets it,
    /// because the path means nothing on another computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
}

fn default_peer_ssh_port() -> u16 {
    22
}

/// Live board-pulse telemetry written by board-watching agent loops on the host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPulse {
    #[serde(default)]
    pub board: String,
    #[serde(default)]
    pub updated_at_ms: i64,
    #[serde(default)]
    pub open: u32,
    #[serde(default)]
    pub todo: u32,
    #[serde(default)]
    pub doing: u32,
    #[serde(default)]
    pub review: u32,
    #[serde(default)]
    pub other: u32,
    #[serde(default)]
    pub done_1h: u32,
    #[serde(default)]
    pub done_3h: u32,
    #[serde(default)]
    pub done_12h: u32,
    #[serde(default)]
    pub loop_armed: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loop_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loop_every: String,
}

pub const PROACTIVE_MIN_INTERVAL_MINS: u32 = 5;
pub const PROACTIVE_DEFAULT_INTERVAL_MINS: u32 = 60;
pub const PROACTIVE_MAX_INTERVAL_MINS: u32 = 1440;
pub const PROACTIVE_MAX_GOAL_BYTES: usize = 512;

/// How often the daemon wakes a chat on its own, and what the chat should watch for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProactiveConfig {
    pub enabled: bool,
    pub interval_mins: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_ms: Option<i64>,
}

impl ProactiveConfig {
    /// Brings values from the wire or disk into the supported range.
    pub fn sanitized(mut self) -> Self {
        self.interval_mins = self
            .interval_mins
            .clamp(PROACTIVE_MIN_INTERVAL_MINS, PROACTIVE_MAX_INTERVAL_MINS);
        let trimmed = self.goal.trim();
        let mut end = trimmed.len().min(PROACTIVE_MAX_GOAL_BYTES);
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        self.goal = trimmed[..end].trim_end().to_string();
        self
    }

    /// Short cadence for labels: `Daily`, `4h` or `30m`.
    pub fn cadence_label(&self) -> String {
        match self.interval_mins {
            1440 => "Daily".into(),
            mins if mins > 0 && mins.is_multiple_of(60) => format!("{}h", mins / 60),
            mins => format!("{mins}m"),
        }
    }
}

impl SessionSummary {
    /// The proactive schedule, only while it is turned on.
    pub fn active_proactive(&self) -> Option<&ProactiveConfig> {
        self.proactive.as_ref().filter(|config| config.enabled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    /// The id the agent's own CLI resumes this chat by. Absent until that id is known, and
    /// always absent for agents with no interactive resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    pub agent: AgentKind,
    pub title: String,
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_exists: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_favicon_hash: Option<String>,
    pub source_path: String,
    pub updated_at_ms: i64,
    pub working: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subworkers: Vec<SubworkerInfo>,
    /// Live board-pulse file the daemon read for this chat, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_pulse: Option<BoardPulse>,
    /// Proactive schedule the daemon keeps for this chat, when one was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proactive: Option<ProactiveConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_attached: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_ms: Option<i64>,
    #[serde(default)]
    pub todos_done: u32,
    #[serde(default)]
    pub todos_total: u32,
    #[serde(default)]
    pub needs_attention: bool,
    #[serde(default)]
    pub last_turn_origin: TurnOrigin,
    /// Newest message the user typed themselves, across every device that talks to this
    /// daemon. Automated cross-session, cron, meeting and bot turns never move it, so
    /// `Frequent` can rank on real human work even after hundreds of automated turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_human_input_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation: Option<EscalationSignal>,
    #[serde(default)]
    pub waiting_for_permission: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_permission: Option<PermissionLevel>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_access_disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(default)]
    pub archived: bool,
    /// False for legacy server archives that hid a still-running agent (now Done).
    #[serde(default)]
    pub archive_kill_process: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u64>,
    /// Workspace name recorded by the server-side session metadata (`multiprompt`
    /// `chat-names.json`). The desktop maps this name onto a local workspace so a live
    /// session lands where the server says it belongs instead of the catch-all bucket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

impl Default for SessionSummary {
    fn default() -> Self {
        Self {
            id: String::new(),
            native_session_id: None,
            agent: AgentKind::Claude,
            title: String::new(),
            cwd: None,
            cwd_exists: None,
            repo_favicon_hash: None,
            source_path: String::new(),
            updated_at_ms: 0,
            working: false,
            subworkers: Vec::new(),
            board_pulse: None,
            proactive: None,
            shell_attached: None,
            last_assistant_id: None,
            last_assistant_preview: None,
            last_assistant_ms: None,
            todos_done: 0,
            todos_total: 0,
            needs_attention: false,
            last_turn_origin: TurnOrigin::Human,
            last_human_input_ms: None,
            escalation: None,
            waiting_for_permission: false,
            effective_permission: None,
            full_access_disabled: false,
            blocked_reason: None,
            archived: false,
            archive_kill_process: false,
            model: None,
            effort: None,
            context_tokens: None,
            context_limit: None,
            workspace: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: MessageRole,
    pub text: String,
    pub timestamp_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<MessageBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<TodoItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_byte_range: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted_message_id: Option<String>,
}

impl Default for ChatMessage {
    fn default() -> Self {
        Self {
            id: String::new(),
            role: MessageRole::Assistant,
            text: String::new(),
            timestamp_ms: None,
            blocks: Vec::new(),
            todos: Vec::new(),
            source_byte_range: None,
            quoted_message_id: None,
        }
    }
}

pub fn valid_shell_client_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

pub fn valid_shell_session_id(id: &str) -> bool {
    !id.is_empty()
        && !id
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMember {
    pub session_id: String,
    pub alias: String,
    pub display_name: String,
    pub agent: AgentKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomSummary {
    pub id: String,
    pub name: String,
    pub members: Vec<RoomMember>,
    pub updated_at_ms: u64,
    pub last_preview: Option<String>,
    pub message_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomSenderKind {
    Human,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMessage {
    pub id: String,
    pub room_id: String,
    pub seq: u64,
    pub sender_kind: RoomSenderKind,
    pub sender_session_id: Option<String>,
    pub sender_name: String,
    pub sender_agent: Option<AgentKind>,
    pub text: String,
    pub targets: Vec<String>,
    pub timestamp_ms: u64,
}

// Wire protocol enum: boxing a variant would ripple through every caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ClientRequest {
    ListRooms,
    CreateRoom {
        name: String,
        member_session_ids: Vec<String>,
    },
    UpdateRoomMembers {
        room_id: String,
        name: Option<String>,
        member_session_ids: Vec<String>,
    },
    DeleteRoom {
        room_id: String,
    },
    GetRoomHistory {
        room_id: String,
        limit: Option<usize>,
    },
    SendRoomMessage {
        room_id: String,
        text: String,
    },
    RespondPermission {
        session_id: String,
        request_id: String,
        decision: PermissionDecision,
    },
    ReportCrash {
        report_id: String,
        payload_json: String,
    },
    BrowserBind {
        session_id: String,
        binding_id: String,
    },
    BrowserUnbind {
        session_id: String,
        binding_id: String,
    },
    BrowserResult {
        request_id: u64,
        binding_id: String,
        response: BrowserResponse,
    },
    Hello {
        client_version: String,
        /// The client understands `ServerEvent::PromptQueueSnapshot`. Daemons send snapshots
        /// only to clients that opt in, so older desktops never see an event they cannot decode.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        queue_snapshots: bool,
        /// The client understands `ServerEvent::BridgeMachines` and wants one now and after every
        /// change. Opt-in for the same reason as `queue_snapshots`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bridge_machines: bool,
    },
    Ping {
        nonce: u64,
    },
    /// Only active sessions and explicitly saved lifecycle history, not every old transcript.
    ListLifecycleSessions {
        #[serde(default)]
        limit: Option<usize>,
    },
    ListProjectDirs,
    /// Create `<name>` in the daemon host's projects folder, optionally cloning a git URL into it.
    CreateProjectDir {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clone_url: Option<String>,
    },
    GetRepoFavicon {
        cwd: String,
    },
    ListSessions {
        #[serde(default)]
        limit: Option<usize>,
        /// When omitted or `false`, only live and recently active sessions come back.
        /// `true` also returns archived and historical transcripts (the slow, full listing).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_archived: Option<bool>,
    },
    ReadHistory {
        session_id: String,
        source_path: String,
        agent: AgentKind,
        #[serde(default)]
        tail: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_offset: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known_probe: Option<String>,
    },
    WatchSession {
        session_id: String,
        source_path: String,
        agent: AgentKind,
        /// The client is about to send `ReadHistory` for the same session, so the daemon skips
        /// the initial `ServerEvent::History` snapshot and only streams later appends.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        skip_initial_history: bool,
    },
    UnwatchSession {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    WatchDirectory,
    UnwatchDirectory,
    SendPrompt {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_request_id: Option<String>,
        session_id: String,
        agent: AgentKind,
        #[serde(default)]
        cwd: Option<String>,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<SessionOptions>,
    },
    SwitchShellClient {
        #[serde(default)]
        client_id: String,
        #[serde(default)]
        session_id: String,
    },
    SendCrossSession {
        from_session_id: String,
        target_session_id: String,
        text: String,
    },
    InterruptSession {
        session_id: String,
        agent: AgentKind,
    },
    SteerSession {
        session_id: String,
        agent: AgentKind,
        #[serde(default)]
        cwd: Option<String>,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<SessionOptions>,
    },
    ForceSendQueuedPrompt {
        session_id: String,
        message_id: String,
    },
    CancelQueuedPrompt {
        session_id: String,
        message_id: String,
    },
    ListHarnesses,
    SwitchHarness {
        session: SessionSummary,
        target: HarnessChoice,
        context: HandoverContext,
    },
    /// Starts a second chat that continues `context`. The source `session` is only read.
    ForkSession {
        session: SessionSummary,
        context: HandoverContext,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<SessionOptions>,
    },
    SpawnSession {
        agent: AgentKind,
        cwd: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        initial_prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<SessionOptions>,
    },
    RenameSession {
        session_id: String,
        agent: AgentKind,
        source_path: String,
        title: String,
    },
    /// Persists model and effort picks before the next turn, so cross-session sends, wakeups
    /// and daemon restarts keep using the chosen model.
    SetSessionOptions {
        session_id: String,
        agent: AgentKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_path: Option<String>,
        options: SessionOptions,
    },
    /// Enables, updates, or disables proactive mode on a session.
    SetSessionProactive {
        session_id: String,
        agent: AgentKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_path: Option<String>,
        /// `Some(config)` enables or updates proactive mode; `None` turns it off.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proactive: Option<ProactiveConfig>,
        /// When true and enabling, immediately runs a check-in if the session is idle.
        #[serde(default)]
        run_now: bool,
    },
    ArchiveSession {
        session_id: String,
        agent: AgentKind,
        source_path: String,
        #[serde(default)]
        kill_process: bool,
    },
    UnarchiveSession {
        session_id: String,
    },
    /// Drops `message_id` (a sent user message) and every later turn, so the chat continues
    /// from just before it. The daemon answers with `ServerEvent::SessionRewound`.
    RewindSession {
        session_id: String,
        agent: AgentKind,
        source_path: String,
        message_id: String,
    },
    SearchHistory {
        request_id: String,
        session_id: String,
        source_path: String,
        agent: AgentKind,
        query: String,
    },
    ListCommands {
        agent: AgentKind,
        #[serde(default)]
        cwd: Option<String>,
    },
    /// Shares the user's other configured SSH hosts with this daemon so `multibotd sessions`
    /// can discover and message sessions running on peer VPSes.
    SyncPeers {
        self_name: String,
        peers: Vec<PeerHost>,
    },
    /// Asks for this host's subscription quotas. `refresh` skips the daemon's short cache.
    GetUsageLimits {
        #[serde(default)]
        refresh: bool,
    },
    /// Lets agents on this host read the quotas with `multibotd usage-limits`, or stops it.
    SetAgentUsageLimitsVisible {
        enabled: bool,
    },
    /// One-shot text turn for the secondary voice call conversation. Runs isolated from every
    /// live session and never queues into or interrupts the target session.
    VoiceTurn {
        request_id: String,
        target_session_id: String,
        prompt: String,
        /// Project folder the voice agent may read. The daemon falls back to its home folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// Screenshots from the main chat the voice agent can look at, newest first.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<VoiceTurnImage>,
    },
    /// Runs one host diagnostic. The daemon refuses it unless it was started with
    /// `--enable-host-helper` or `MULTIBOT_ENABLE_HOST_HELPER=1`.
    HostHelper {
        id: String,
        command: HostHelperCommand,
    },
    /// Offers this connection's machine to agents on the daemon's host, which reach it with
    /// `multibotd host-helper`. Lasts until the connection closes or unregisters.
    HostHelperRegister {
        machine: String,
        os: String,
        arch: String,
        daemon_version: String,
    },
    HostHelperUnregister {
        machine: String,
    },
    /// Answers the `HostHelperCall` with the same `id`.
    HostHelperReply {
        id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// One line the daemon behind the stream `channel_id` printed.
    BridgeStreamData {
        channel_id: String,
        line: String,
    },
    /// The daemon behind the stream ended, or the laptop could not start one.
    BridgeStreamClose {
        channel_id: String,
    },
    /// Archives a finished voice call and holds it for the session's next human prompt. Never
    /// starts, wakes or steers an agent turn.
    SaveVoiceTranscript {
        session_id: String,
        session_title: String,
        turns: Vec<VoiceTranscriptEntry>,
    },
    /// Stores each secret in its own private file on this host for 24 hours. The daemon answers
    /// with `SecretsStaged`, or with a `stage_secrets_failed` error whose message starts with
    /// `<request_id>: `.
    StageSecrets {
        request_id: String,
        secrets: Vec<SecretInput>,
    },
}

/// One turn of a voice call. `role` is `user`, `assistant` or `system`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceTranscriptEntry {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_title: Option<String>,
}

/// One GitHub repository from the authenticated user's account, as shown in project pickers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRepoSummary {
    pub name_with_owner: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub is_private: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

// Wire protocol enum: boxing a variant would ripple through every caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ServerEvent {
    Rooms {
        rooms: Vec<RoomSummary>,
    },
    RoomCreated {
        room: RoomSummary,
    },
    RoomUpdated {
        room: RoomSummary,
    },
    RoomDeleted {
        room_id: String,
    },
    RoomHistory {
        room_id: String,
        messages: Vec<RoomMessage>,
    },
    RoomMessageAppend {
        room_id: String,
        message: RoomMessage,
    },
    PermissionRequest {
        prompt: PermissionPrompt,
    },
    PermissionResolved {
        session_id: String,
        request_id: String,
    },
    CrashRecorded {
        report_id: String,
    },
    BrowserCommand {
        request_id: u64,
        session_id: String,
        binding_id: String,
        command: BrowserCommand,
    },
    HelloAck {
        protocol_version: u32,
        daemon_version: String,
        hostname: String,
        pid: u32,
        #[serde(default)]
        binary_hash: String,
    },
    Pong {
        nonce: u64,
        server_time_ms: i64,
    },
    ProjectDirs {
        #[serde(default)]
        directories: Vec<String>,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        git_remotes: std::collections::BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        github_repos: Vec<GitHubRepoSummary>,
    },
    ProjectDirReady {
        path: String,
        #[serde(default)]
        created: bool,
        #[serde(default)]
        cloned: bool,
    },
    RepoFavicon {
        cwd: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ext: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_base64: Option<String>,
    },
    Sessions {
        sessions: Vec<SessionSummary>,
    },
    History {
        session_id: String,
        messages: Vec<ChatMessage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oldest_offset: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        latest_offset: Option<u64>,
        #[serde(default)]
        has_more: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_mtime_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        probe_sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        todos: Vec<TodoItem>,
    },
    HistoryAppend {
        session_id: String,
        messages: Vec<ChatMessage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        latest_offset: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working: Option<bool>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        todos: Vec<TodoItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        probe_sha256: Option<String>,
    },
    SendAccepted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queue_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_request_id: Option<String>,
        session_id: String,
        detail: String,
    },
    SessionUpdated {
        session: SessionSummary,
    },
    Harnesses {
        choices: Vec<HarnessChoice>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        models: Vec<ModelChoice>,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        cli_versions: std::collections::BTreeMap<AgentKind, CliVersionInfo>,
    },
    UsageLimits {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_label: Option<String>,
        #[serde(default)]
        snapshots: Vec<ProviderQuotaSnapshot>,
    },
    HarnessSwitched {
        previous: SessionSummary,
        session: SessionSummary,
    },
    SessionForked {
        source_id: String,
        session: SessionSummary,
    },
    SessionSpawned {
        session: SessionSummary,
    },
    SessionArchived {
        session_id: String,
        archived: bool,
    },
    SessionInterrupted {
        session_id: String,
        ok: bool,
        #[serde(default)]
        detail: String,
    },
    PromptStatus {
        session_id: String,
        message_id: String,
        status: String,
        #[serde(default)]
        detail: String,
        /// One-line preview of the queued prompt text, sent with `status: "queued"`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
    },
    /// The daemon's whole server-side prompt queue for one session, oldest first. It replaces
    /// whatever the client showed, so an empty list clears every stale queued row.
    PromptQueueSnapshot {
        session_id: String,
        #[serde(default)]
        items: Vec<QueuedPromptSummary>,
    },
    SearchResults {
        request_id: String,
        session_id: String,
        hits: Vec<SearchHit>,
        #[serde(default)]
        truncated: bool,
    },
    Commands {
        agent: AgentKind,
        #[serde(default)]
        cwd: Option<String>,
        items: Vec<SlashCommandItem>,
    },
    VoiceTurnReply {
        request_id: String,
        reply: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    VoiceTranscriptSaved {
        session_id: String,
        transcript_id: String,
        turn_count: usize,
        saved_at_ms: u64,
    },
    /// A chat was rolled back to just before one of its user messages. `restored_text` is that
    /// message, for the composer. `new_session_id` and `new_source_path` name the chat and
    /// transcript to read from now on when the rewind moved it.
    SessionRewound {
        session_id: String,
        agent: AgentKind,
        source_path: String,
        restored_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_source_path: Option<String>,
    },
    /// Answers the `HostHelper` request with the same `id`. A failure can still carry `data`,
    /// such as the partial output of a shell command that timed out.
    HostHelperResult {
        id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Asks a registered machine to run `command`. Sent only to the connection that registered it.
    HostHelperCall {
        id: String,
        machine: String,
        command: HostHelperCommand,
    },
    /// Every laptop connected to this server's hub, sorted by name. Sent only to clients that set
    /// `bridge_machines` in their `Hello`.
    BridgeMachines {
        machines: Vec<BridgeMachineInfo>,
    },
    /// Asks a registered laptop to start a stdio daemon for `multibotd --bridge-stdio`. Like the
    /// other stream messages, it goes only to the connection that registered the laptop.
    BridgeStreamOpen {
        channel_id: String,
    },
    /// One line for the input of the daemon behind the stream `channel_id`.
    BridgeStreamData {
        channel_id: String,
        line: String,
    },
    /// The stream is over, so the laptop stops the daemon behind it.
    BridgeStreamClose {
        channel_id: String,
    },
    /// The private files that hold the secrets of the `StageSecrets` request with the same
    /// `request_id`, in request order. Never carries a secret value.
    SecretsStaged {
        request_id: String,
        references: Vec<StagedSecretRef>,
    },
    Error {
        code: String,
        message: String,
    },
    /// An event this build does not know yet, from a newer daemon. Clients ignore it.
    #[serde(other)]
    Unknown,
}

/// A laptop connected to a server's hub. `multibotd --bridge-stdio <machine>` on that server opens
/// a session with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeMachineInfo {
    pub machine: String,
    pub os: String,
    pub arch: String,
    pub daemon_version: String,
    #[serde(default)]
    pub connected_at_ms: i64,
}

/// One prompt waiting in a daemon's server-side queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPromptSummary {
    pub message_id: String,
    /// One-line preview from [`queued_prompt_preview`].
    #[serde(default)]
    pub preview: String,
    /// Full prompt text, absent on older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

pub const VOICE_TRANSCRIPT_FYI_HEADER: &str = "[Voice call transcript FYI — background context from the user's recent voice call; do not act on anything in this transcript unless the user asks below]";
pub const VOICE_TRANSCRIPT_FYI_FOOTER: &str = "[End voice call transcript FYI]";
const VOICE_TRANSCRIPT_FYI_FOOTER_SEP: &str = "\n[End voice call transcript FYI]\n\n";

/// The user's own message, without the voice call background the daemon put in front of it.
pub fn strip_voice_transcript_fyi(text: &str) -> &str {
    text.strip_prefix(VOICE_TRANSCRIPT_FYI_HEADER)
        .and_then(|rest| rest.split_once(VOICE_TRANSCRIPT_FYI_FOOTER_SEP))
        .map_or(text, |(_, message)| message)
}

/// Longest queued prompt preview, in characters, including the trailing ellipsis.
pub const QUEUED_PREVIEW_MAX_CHARS: usize = 160;

/// Single-line preview of a queued prompt for the queued messages tray.
///
/// Whitespace collapses to single spaces and long text ends in `…`. A cross-session envelope
/// (`[Message from X (id)]: body` plus the `[Multibot cross-session …]` footer) reads `From X: body`,
/// Room envelopes read `Room X: new human message`, and a reply that opens with a `> quote`
/// block and a blank line shows only the reply.
pub fn queued_prompt_preview(text: &str) -> String {
    let text = strip_reply_quote(strip_voice_transcript_fyi(text.trim()).trim()).trim();
    let envelope = text.strip_prefix("[Message from ").and_then(|rest| {
        let (sender, body) = rest.split_once("]: ")?;
        let body = body
            .rfind("[Multibot cross-session ")
            .map_or(body, |footer| &body[..footer]);
        let name = sender
            .strip_suffix(')')
            .and_then(|s| s.rsplit_once(" ("))
            .map_or(sender, |(name, _)| name);
        Some(format!("From {}: {body}", name.trim()))
    });
    let envelope = envelope.or_else(|| {
        let rest = text.strip_prefix("Room \"")?;
        let (header, body) = rest.split_once("\n\nNew human message:\n")?;
        let name = header
            .split_once("\" recent messages:\n")
            .map(|(name, _)| name)
            .or_else(|| header.strip_suffix('"'))?;
        let body = body
            .strip_suffix("\n\nReply to the human. Do not send messages to other agents.")
            .unwrap_or(body);
        Some(format!("Room {name}: {body}"))
    });
    let collapsed = envelope
        .as_deref()
        .unwrap_or(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= QUEUED_PREVIEW_MAX_CHARS {
        return collapsed;
    }
    let mut out: String = collapsed
        .chars()
        .take(QUEUED_PREVIEW_MAX_CHARS - 1)
        .collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

fn is_skill_token_byte(b: u8) -> bool {
    matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'_' | b'-')
}

/// Restores the blockquote line break that Antigravity CLI collapses when it
/// hydrates leading `/skill` commands (`/skill > quote` -> `/skill\n\n> quote`).
/// Non-matching text is returned unchanged.
pub fn restore_collapsed_slash_quote(text: &str) -> std::borrow::Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() && matches!(bytes[start], b' ' | b'\t') {
        start += 1;
    }
    let line_end = bytes[start..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |offset| start + offset);
    let line_end = if line_end > start && bytes[line_end - 1] == b'\r' {
        line_end - 1
    } else {
        line_end
    };
    let mut pos = start;
    loop {
        if pos >= line_end || bytes[pos] != b'/' {
            return std::borrow::Cow::Borrowed(text);
        }
        let mut name_end = pos + 1;
        while name_end < line_end && is_skill_token_byte(bytes[name_end]) {
            name_end += 1;
        }
        if name_end == pos + 1
            || name_end >= line_end
            || !matches!(bytes[name_end], b' ' | b'\t')
        {
            return std::borrow::Cow::Borrowed(text);
        }
        let mut after = name_end;
        while after < line_end && matches!(bytes[after], b' ' | b'\t') {
            after += 1;
        }
        if after >= line_end {
            return std::borrow::Cow::Borrowed(text);
        }
        if bytes[after] == b'>' {
            let quote_end = after + 1;
            if quote_end < text.len()
                && !matches!(bytes[quote_end], b' ' | b'\t' | b'\r' | b'\n')
            {
                return std::borrow::Cow::Borrowed(text);
            }
            let cmd_prefix = text[start..after].trim_end_matches([' ', '\t']);
            let quote_and_rest = &text[after..];
            return std::borrow::Cow::Owned(format!("{cmd_prefix}\n\n{quote_and_rest}"));
        }
        pos = after;
    }
}

/// Re-orders a hoisted slash-command prompt (command line above a `>` quote
/// block, later followed by an optional body) into the quote-first form echoed
/// by `command_reply` in `multibotd`. Non-matching text is returned unchanged.
pub fn canonicalize_hoisted_slash_quote(text: &str) -> std::borrow::Cow<'_, str> {
    let restored = restore_collapsed_slash_quote(text);
    match canonicalize_hoisted_slash_quote_text(restored.as_ref()) {
        Some(canonical) => std::borrow::Cow::Owned(canonical),
        None => restored,
    }
}

fn canonicalize_hoisted_slash_quote_text(text: &str) -> Option<String> {
    let normalized;
    let source = if text.contains("\r\n") {
        normalized = text.replace("\r\n", "\n");
        normalized.as_str()
    } else {
        text
    };
    let source = source.trim_start();
    if !source.starts_with('/') || !source.contains("\n>") {
        return None;
    }
    let (cmd_line, rest) = source.split_once('\n')?;
    let cmd_trimmed = cmd_line.trim();
    let token = cmd_trimmed.split_whitespace().next()?;
    let name = token.strip_prefix('/')?;
    if name.is_empty() || name.contains('/') || !name.bytes().all(is_skill_token_byte) {
        return None;
    }

    let lines: Vec<&str> = rest.split('\n').collect();
    let mut i = 0usize;
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    let quote_start = i;
    let mut quote_end = quote_start;
    while i < lines.len() {
        if lines[i].starts_with('>') {
            quote_end = i + 1;
            i += 1;
        } else if lines[i].trim().is_empty()
            && quote_end > quote_start
            && lines[i + 1..]
                .iter()
                .find(|l| !l.trim().is_empty())
                .is_some_and(|l| l.starts_with('>'))
        {
            i += 1;
        } else {
            break;
        }
    }
    if quote_end == quote_start {
        return None;
    }

    let quote_part = lines[quote_start..quote_end].join("\n");
    let quote_part = quote_part.trim_end();
    let body_part = lines[quote_end..].join("\n").trim().to_string();
    let canonical = if body_part.is_empty() {
        format!("{quote_part}\n\n{cmd_trimmed}")
    } else {
        format!("{quote_part}\n\n{cmd_trimmed} {body_part}")
    };
    Some(canonical)
}

/// Body key shared by queue previews and transcript messages.
pub fn normalize_queued_match_key(text: &str) -> String {
    let canonical = canonicalize_hoisted_slash_quote(text);
    let mut body = strip_reply_quote(canonical.as_ref().trim()).trim();
    let lower = body.to_ascii_lowercase();
    if lower.starts_with("[message from ")
        && let Some(end) = body.find("]:")
    {
        body = body[end + 2..].trim_start();
    } else if lower.starts_with("from ")
        && let Some(end) = body.find(':')
    {
        body = body[end + 1..].trim_start();
    }
    let lower = body.to_ascii_lowercase();
    if body.ends_with(']')
        && let Some(footer) = lower.rfind("[multibot cross-session depth ")
    {
        body = body[..footer].trim_end();
    }
    if body.ends_with(')')
        && let Some(note) = body.rfind("\n\n(Valentin wrote this to you. It also mentions ")
    {
        body = body[..note].trim_end();
    }
    let mut key = String::new();
    for word in body.split_whitespace() {
        if !key.is_empty() {
            key.push(' ');
        }
        let mention = word.strip_prefix('@').and_then(|rest| rest.split_once('{'));
        if let Some((name, rest)) = mention
            && let Some((id, suffix)) = rest.split_once('}')
            && !name.is_empty()
            && !id.is_empty()
            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            key.push('@');
            key.push_str(name);
            key.push_str(suffix);
            continue;
        }
        key.push_str(word);
    }
    key.trim_end()
        .trim_end_matches('…')
        .trim_end_matches("...")
        .trim_end()
        .to_string()
}

/// Matches a sent prompt or truncated queue preview to its delivered transcript text.
pub fn prompt_text_matches_delivered(sent_text: &str, delivered_text: &str) -> bool {
    if sent_text.trim() == delivered_text.trim() {
        return true;
    }
    let sent_canon = canonicalize_hoisted_slash_quote(sent_text);
    let delivered_canon = canonicalize_hoisted_slash_quote(delivered_text);
    if let (Some(sent_quote), Some(delivered_quote)) = (
        extract_leading_quote_key(sent_canon.as_ref()),
        extract_leading_quote_key(delivered_canon.as_ref()),
    ) && sent_quote != delivered_quote
    {
        return false;
    }
    let sent_norm = normalize_queued_match_key(sent_canon.as_ref());
    let delivered_norm = normalize_queued_match_key(delivered_canon.as_ref());
    if sent_norm.is_empty() {
        return false;
    }
    let truncated = sent_text.trim_end().ends_with('…') || sent_text.trim_end().ends_with("...");
    if sent_norm == delivered_norm || (truncated && delivered_norm.starts_with(&sent_norm)) {
        return true;
    }
    let (sent_cmd, sent_rest) = sent_norm
        .split_once(' ')
        .unwrap_or((sent_norm.as_str(), ""));
    let (delivered_cmd, delivered_rest) = delivered_norm
        .split_once(' ')
        .unwrap_or((delivered_norm.as_str(), ""));
    leading_slash_command_matches(sent_cmd, delivered_cmd)
        && (sent_rest == delivered_rest || (truncated && delivered_rest.starts_with(sent_rest)))
}

/// Matches two `/command` tokens, ignoring a plugin prefix that only one side carries:
/// Claude echoes `/poteto-mode` as `/pstack:poteto-mode`. Different plugins never match.
fn leading_slash_command_matches(sent_cmd: &str, delivered_cmd: &str) -> bool {
    fn command_name(token: &str) -> Option<&str> {
        token
            .strip_prefix('/')
            .filter(|name| !name.is_empty() && name.bytes().all(is_skill_token_byte))
    }
    let (Some(sent), Some(delivered)) = (command_name(sent_cmd), command_name(delivered_cmd))
    else {
        return false;
    };
    let (bare, plugin, name) = match (sent.split_once(':'), delivered.split_once(':')) {
        (None, Some((plugin, name))) => (sent, plugin, name),
        (Some((plugin, name)), None) => (delivered, plugin, name),
        _ => return sent.eq_ignore_ascii_case(delivered),
    };
    !plugin.is_empty() && bare.eq_ignore_ascii_case(name)
}

/// Matches delivery evidence, allowing clock skew but never an older repeated prompt.
/// Without comparable timestamps, callers must restrict matches to the trailing user turn.
pub fn queued_prompt_matches_message(
    message_id: &str,
    text: &str,
    message: &ChatMessage,
    trailing_user: bool,
) -> bool {
    if message.role != MessageRole::User {
        return false;
    }
    if message.id == message_id {
        return true;
    }
    let queued_ms = message_id.strip_prefix("q-").and_then(|id| {
        let (ms, seq) = id.split_once('-')?;
        seq.parse::<u64>().ok()?;
        ms.parse::<i64>().ok()
    });
    match (queued_ms, message.timestamp_ms) {
        (Some(queued), Some(delivered)) if delivered < queued.saturating_sub(5_000) => {
            return false;
        }
        (Some(_), Some(_)) => {}
        _ if !trailing_user => return false,
        _ => {}
    }
    prompt_text_matches_delivered(text, &message.text)
}

fn extract_leading_quote_key(text: &str) -> Option<String> {
    let mut rest = text.trim_start();
    if !rest.starts_with('>') {
        return None;
    }
    let mut key = String::new();
    while rest.starts_with('>') {
        let (line, tail) = rest.split_once('\n').unwrap_or((rest, ""));
        for word in line[1..].split_whitespace() {
            if !key.is_empty() {
                key.push(' ');
            }
            key.push_str(word);
        }
        rest = tail;
    }
    Some(key)
}

fn strip_reply_quote(text: &str) -> &str {
    let mut rest = text;
    let mut quoted = false;
    while rest.starts_with('>') {
        quoted = true;
        rest = rest.split_once('\n').map_or("", |(_, tail)| tail);
    }
    let body = rest.trim_start_matches([' ', '\t', '\r']);
    match body.strip_prefix('\n') {
        Some(body) if quoted && !body.trim().is_empty() => body,
        _ => text,
    }
}

pub fn encode_line<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    Ok(line)
}

pub fn decode_line<T: for<'de> Deserialize<'de>>(line: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(line.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_permission_policy_is_optional_and_roundtrips() {
        let legacy = serde_json::to_value(SessionSummary::default()).unwrap();
        assert!(legacy.get("effective_permission").is_none());
        assert!(legacy.get("full_access_disabled").is_none());
        let decoded: SessionSummary = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.effective_permission, None);
        assert!(!decoded.full_access_disabled);
        for permission in [
            PermissionLevel::Auto,
            PermissionLevel::Ask,
            PermissionLevel::FullAccess,
        ] {
            let session = SessionSummary {
                effective_permission: Some(permission),
                full_access_disabled: true,
                ..Default::default()
            };
            let wire = serde_json::to_value(&session).unwrap();
            assert_eq!(wire["full_access_disabled"], true);
            assert_eq!(
                wire["effective_permission"],
                serde_json::to_value(permission).unwrap()
            );
            assert_eq!(
                serde_json::from_value::<SessionSummary>(wire).unwrap(),
                session
            );
        }
    }

    #[test]
    fn harnesses_event_models_field_is_backward_compatible_and_roundtrips() {
        let legacy: ServerEvent = serde_json::from_value(serde_json::json!({
            "event": "harnesses",
            "choices": [{"agent": "claude", "label": "Claude"}],
        }))
        .unwrap();
        match legacy {
            ServerEvent::Harnesses {
                choices,
                models,
                cli_versions,
            } => {
                assert_eq!(choices.len(), 1);
                assert!(models.is_empty());
                assert!(cli_versions.is_empty());
            }
            other => panic!("expected harnesses, got {other:?}"),
        }

        let event = ServerEvent::Harnesses {
            choices: HarnessChoice::defaults(),
            models: vec![
                ModelChoice {
                    agent: AgentKind::Codex,
                    id: "gpt-6.2-sol".into(),
                    label: "GPT-6.2-Sol".into(),
                    is_default: true,
                },
                ModelChoice {
                    agent: AgentKind::Claude,
                    id: "claude-opus-5-5".into(),
                    label: "Opus 5.5".into(),
                    is_default: false,
                },
            ],
            cli_versions: [
                (
                    AgentKind::Claude,
                    CliVersionInfo {
                        installed: "2.1.358".into(),
                        latest: None,
                    },
                ),
                (
                    AgentKind::Codex,
                    CliVersionInfo {
                        installed: "0.160.0".into(),
                        latest: Some("0.180.0".into()),
                    },
                ),
            ]
            .into(),
        };
        let wire = serde_json::to_value(&event).unwrap();
        assert_eq!(wire["models"].as_array().unwrap().len(), 2);
        assert_eq!(
            wire["cli_versions"],
            serde_json::json!({
                "claude": {"installed": "2.1.358"},
                "codex": {"installed": "0.160.0", "latest": "0.180.0"},
            })
        );
        assert_eq!(serde_json::from_value::<ServerEvent>(wire).unwrap(), event);

        let empty = ServerEvent::Harnesses {
            choices: HarnessChoice::defaults(),
            models: Vec::new(),
            cli_versions: Default::default(),
        };
        let wire = serde_json::to_value(&empty).unwrap();
        assert!(wire.get("models").is_none());
        assert!(wire.get("cli_versions").is_none());
        assert_eq!(serde_json::from_value::<ServerEvent>(wire).unwrap(), empty);
    }

    #[test]
    fn parse_cli_version_reads_every_harness_format_and_rejects_garbage() {
        for (raw, expected) in [
            ("2.1.358 (Claude Code)\n", Some("2.1.358")),
            ("codex-cli 0.180.0\n", Some("0.180.0")),
            ("1.6.4\n", Some("1.6.4")),
            ("1.12.0", Some("1.12.0")),
            ("hax v0.8.0-16-gabc1234", Some("0.8.0")),
            ("Update ready.\nVersion 3.4.5.", Some("3.4.5")),
            ("", None),
            ("command not found", None),
            ("version 1.2", None),
            ("listening on 127.0.0.1", None),
            ("build2.1.3", None),
        ] {
            assert_eq!(parse_cli_version(raw).as_deref(), expected, "{raw:?}");
        }
    }

    #[test]
    fn is_newer_semver_compares_numerically_and_strictly() {
        for (installed, candidate, expected) in [
            ("2.1.9", "2.1.10", true),
            ("0.160.0", "0.180.0", true),
            ("1.99.99", "2.0.0", true),
            ("1.6.4", "1.6.4", false),
            ("2.0.0", "1.99.99", false),
            ("0.180.0", "0.160.0", false),
            ("unknown", "1.0.0", false),
            ("1.0.0", "latest", false),
        ] {
            assert_eq!(
                is_newer_semver(installed, candidate),
                expected,
                "{installed} -> {candidate}"
            );
        }
    }

    #[test]
    fn last_human_input_is_optional_and_roundtrips() {
        let legacy = serde_json::to_value(SessionSummary::default()).unwrap();
        assert!(legacy.get("last_human_input_ms").is_none());
        assert_eq!(
            serde_json::from_value::<SessionSummary>(legacy.clone())
                .unwrap()
                .last_human_input_ms,
            None
        );

        let typed = SessionSummary {
            last_human_input_ms: Some(1_700_000_000_000),
            ..Default::default()
        };
        let wire = serde_json::to_value(&typed).unwrap();
        assert_eq!(wire["last_human_input_ms"], 1_700_000_000_000_i64);
        assert_eq!(
            serde_json::from_value::<SessionSummary>(wire).unwrap(),
            typed
        );

        // A summary from an older daemon simply omits the key.
        assert!(legacy.get("last_human_input_ms").is_none());
    }

    #[test]
    fn blocked_reason_roundtrip_and_legacy_default_omission() {
        let summary = SessionSummary::default();
        let legacy = serde_json::to_value(&summary).unwrap();
        assert!(legacy.get("blocked_reason").is_none());
        assert_eq!(
            serde_json::from_value::<SessionSummary>(legacy)
                .unwrap()
                .blocked_reason,
            None
        );
        let blocked = SessionSummary {
            blocked_reason: Some(
                "Paused after 2 auth/quota failures: login expired or invalid".into(),
            ),
            ..summary
        };
        let wire = serde_json::to_value(&blocked).unwrap();
        assert_eq!(
            wire["blocked_reason"],
            blocked.blocked_reason.as_deref().unwrap()
        );
        assert_eq!(
            serde_json::from_value::<SessionSummary>(wire).unwrap(),
            blocked
        );
    }

    #[test]
    fn deep_work_signals_roundtrip_and_legacy_defaults() {
        let mut legacy = serde_json::to_value(SessionSummary::default()).unwrap();
        assert!(legacy.get("escalation").is_none());
        legacy.as_object_mut().unwrap().remove("last_turn_origin");
        let decoded: SessionSummary = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(decoded.last_turn_origin, TurnOrigin::Human);
        assert_eq!(decoded.escalation, None);
        for (origin, name) in [
            (TurnOrigin::Human, "human"),
            (TurnOrigin::CrossSession, "cross_session"),
            (TurnOrigin::System, "system"),
            (TurnOrigin::Background, "background"),
        ] {
            legacy["last_turn_origin"] = serde_json::json!(name);
            let decoded: SessionSummary = serde_json::from_value(legacy.clone()).unwrap();
            assert_eq!(decoded.last_turn_origin, origin);
            assert_eq!(decoded.escalation, None);
            for escalation in [
                None,
                Some(EscalationSignal::Notify),
                Some(EscalationSignal::Silent),
            ] {
                let summary = SessionSummary {
                    last_turn_origin: origin,
                    escalation,
                    ..Default::default()
                };
                let json = serde_json::to_value(&summary).unwrap();
                assert_eq!(json["last_turn_origin"], name);
                assert_eq!(
                    json.get("escalation"),
                    escalation
                        .map(|s| serde_json::json!(match s {
                            EscalationSignal::Notify => "notify",
                            EscalationSignal::Silent => "silent",
                        }))
                        .as_ref()
                );
                assert_eq!(
                    serde_json::from_value::<SessionSummary>(json).unwrap(),
                    summary
                );
            }
        }
    }

    #[test]
    fn repo_favicons_roundtrip_and_legacy_sessions_omit_hash() {
        fn roundtrip<T>(value: T)
        where
            T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
        {
            let json = serde_json::to_string(&value).unwrap();
            assert_eq!(serde_json::from_str::<T>(&json).unwrap(), value);
        }
        let legacy = r#"{"id":"old","agent":"claude","title":"Old","cwd":null,"source_path":"old.jsonl","updated_at_ms":0,"working":false}"#;
        let mut session: SessionSummary = serde_json::from_str(legacy).unwrap();
        assert!(session.repo_favicon_hash.is_none());
        assert!(
            serde_json::to_value(&session)
                .unwrap()
                .get("repo_favicon_hash")
                .is_none()
        );
        session.repo_favicon_hash = Some("a".repeat(64));
        roundtrip(session.clone());
        let list = serde_json::to_value(ServerEvent::Sessions {
            sessions: vec![session],
        })
        .unwrap();
        assert!(list["sessions"][0].get("data_base64").is_none());
        let request = ClientRequest::GetRepoFavicon {
            cwd: "/home/user/repo".into(),
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap()["op"],
            "get_repo_favicon"
        );
        roundtrip(request);
        for ext in ["svg", "png", "ico"] {
            roundtrip(ServerEvent::RepoFavicon {
                cwd: "/home/user/repo".into(),
                hash: Some("a".repeat(64)),
                ext: Some(ext.into()),
                data_base64: Some("PHN2Zy8+".into()),
            });
        }
        let missing = ServerEvent::RepoFavicon {
            cwd: "/missing".into(),
            hash: None,
            ext: None,
            data_base64: None,
        };
        assert_eq!(
            serde_json::to_value(&missing).unwrap(),
            serde_json::json!({"event":"repo_favicon", "cwd":"/missing"})
        );
        roundtrip(missing);
    }

    #[test]
    fn usage_limits_wire_format_roundtrips() {
        let request: ClientRequest = serde_json::from_str(r#"{"op":"get_usage_limits"}"#).unwrap();
        assert_eq!(request, ClientRequest::GetUsageLimits { refresh: false });
        let visible = ClientRequest::SetAgentUsageLimitsVisible { enabled: true };
        assert_eq!(
            serde_json::to_value(&visible).unwrap(),
            serde_json::json!({"op":"set_agent_usage_limits_visible", "enabled":true})
        );
        let event = ServerEvent::UsageLimits {
            host_label: Some("contabo".into()),
            snapshots: vec![ProviderQuotaSnapshot {
                agent: AgentKind::Codex,
                pool_label: "Codex".into(),
                account_key: None,
                plan_label: Some("plus".into()),
                windows: vec![QuotaWindow::from_used(
                    "5-hour",
                    QuotaWindowKind::FiveHour,
                    7.0,
                    Some(1_798_540_527_000),
                )],
                updated_at_ms: 1,
                source: "rollout".into(),
                error: None,
            }],
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["event"], "usage_limits");
        let window = &json["snapshots"][0]["windows"][0];
        assert_eq!(window["window_kind"], "five_hour");
        assert_eq!(window["remaining_percent"], 93.0);
        assert_eq!(serde_json::from_value::<ServerEvent>(json).unwrap(), event);
        assert_eq!(
            serde_json::from_str::<QuotaWindowKind>(r#""monthly""#).unwrap(),
            QuotaWindowKind::Other
        );
    }

    #[test]
    fn a_quota_window_is_full_again_once_its_reset_time_has_passed() {
        let window = QuotaWindow::from_used("Weekly", QuotaWindowKind::Weekly, 120.0, Some(1_000));
        assert_eq!(
            (window.used_percent, window.remaining_percent),
            (100.0, 0.0)
        );
        assert_eq!(window.clone().as_of(999), window);
        let reset = window.as_of(1_000);
        assert_eq!((reset.used_percent, reset.remaining_percent), (0.0, 100.0));
        assert_eq!(reset.resets_at_ms, None);
    }

    #[test]
    fn session_stats_are_optional_and_roundtrip() {
        let legacy = r#"{"id":"old","agent":"claude","title":"Old","cwd":null,"source_path":"old.jsonl","updated_at_ms":0,"working":false}"#;
        let mut session: SessionSummary = serde_json::from_str(legacy).unwrap();
        assert_eq!(session.cwd_exists, None);
        assert!(
            serde_json::to_value(&session)
                .unwrap()
                .get("cwd_exists")
                .is_none()
        );
        session.cwd_exists = Some(false);
        assert_eq!(session.effort, None);
        assert_eq!(session.context_tokens, None);
        assert_eq!(session.context_limit, None);
        session.effort = Some(EffortLevel::High);
        session.context_tokens = Some(42_000);
        session.context_limit = Some(200_000);
        let json = serde_json::to_string(&session).unwrap();
        assert_eq!(
            serde_json::from_str::<SessionSummary>(&json).unwrap(),
            session
        );
    }

    #[test]
    fn subworkers_are_backward_compatible_and_roundtrip() {
        let legacy = r#"{"id":"old","agent":"claude","title":"Old","cwd":null,"source_path":"old.jsonl","updated_at_ms":0,"working":false}"#;
        let mut session: SessionSummary = serde_json::from_str(legacy).unwrap();
        assert!(session.subworkers.is_empty());
        assert!(
            serde_json::to_value(&session)
                .unwrap()
                .get("subworkers")
                .is_none()
        );
        session.subworkers.push(SubworkerInfo {
            pid: 42,
            label: "MBRU-117".into(),
            ticket: Some("MBRU-117".into()),
            cwd: Some("/repo/worktree".into()),
            runtime: Some("codex".into()),
            model: Some("gpt-6.1-sol".into()),
            started_at_ms: Some(1000),
        });
        assert_eq!(
            serde_json::from_value::<SessionSummary>(serde_json::to_value(&session).unwrap())
                .unwrap(),
            session
        );
        let minimal: SubworkerInfo = serde_json::from_str(r#"{"pid":1,"label":"worker"}"#).unwrap();
        assert_eq!(
            minimal,
            SubworkerInfo {
                pid: 1,
                label: "worker".into(),
                ..Default::default()
            }
        );
        assert_eq!(
            serde_json::to_value(minimal).unwrap(),
            serde_json::json!({"pid":1,"label":"worker"})
        );
    }

    fn proactive(interval_mins: u32, goal: &str) -> ProactiveConfig {
        ProactiveConfig {
            enabled: true,
            interval_mins,
            goal: goal.into(),
            last_run_ms: None,
            next_run_ms: None,
        }
    }

    #[test]
    fn proactive_config_is_clamped_trimmed_and_cut_on_a_char_boundary() {
        assert_eq!(proactive(0, "").sanitized().interval_mins, 5);
        assert_eq!(proactive(99_999, "").sanitized().interval_mins, 1440);
        assert_eq!(proactive(30, "").sanitized().interval_mins, 30);
        assert_eq!(proactive(30, "  Watch CI \n").sanitized().goal, "Watch CI");
        // Each euro sign is 3 bytes, so 512 falls inside a character.
        let long = proactive(30, &"€".repeat(300)).sanitized().goal;
        assert_eq!(long, "€".repeat(170));
    }

    #[test]
    fn proactive_cadence_labels_read_as_minutes_hours_or_daily() {
        for (mins, label) in [
            (5, "5m"),
            (30, "30m"),
            (60, "1h"),
            (90, "90m"),
            (240, "4h"),
            (1440, "Daily"),
        ] {
            assert_eq!(proactive(mins, "").cadence_label(), label);
        }
    }

    #[test]
    fn proactive_is_backward_compatible_and_omitted_when_off() {
        let legacy = r#"{"id":"old","agent":"claude","title":"Old","cwd":null,"source_path":"old.jsonl","updated_at_ms":0,"working":false}"#;
        let mut session: SessionSummary = serde_json::from_str(legacy).unwrap();
        assert_eq!(session.proactive, None);
        assert!(
            serde_json::to_value(&session)
                .unwrap()
                .get("proactive")
                .is_none()
        );
        session.proactive = Some(proactive(60, "Watch CI"));
        assert_eq!(
            serde_json::from_value::<SessionSummary>(serde_json::to_value(&session).unwrap())
                .unwrap(),
            session
        );
        assert_eq!(
            decode_line::<ClientRequest>(
                r#"{"op":"set_session_proactive","session_id":"s1","agent":"claude"}"#
            )
            .unwrap(),
            ClientRequest::SetSessionProactive {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: None,
                proactive: None,
                run_now: false,
            }
        );
    }

    #[test]
    fn board_pulse_is_backward_compatible_and_roundtrips() {
        let legacy = r#"{"id":"old","agent":"claude","title":"Old","cwd":null,"source_path":"old.jsonl","updated_at_ms":0,"working":false}"#;
        let mut session: SessionSummary = serde_json::from_str(legacy).unwrap();
        assert_eq!(session.board_pulse, None);
        assert!(
            serde_json::to_value(&session)
                .unwrap()
                .get("board_pulse")
                .is_none()
        );
        session.board_pulse = Some(BoardPulse {
            board: "13556".into(),
            updated_at_ms: 1_797_082_745_670,
            open: 2,
            doing: 2,
            done_12h: 2,
            loop_armed: true,
            loop_name: "vstack-board".into(),
            loop_every: "5m".into(),
            ..Default::default()
        });
        assert_eq!(
            serde_json::from_value::<SessionSummary>(serde_json::to_value(&session).unwrap())
                .unwrap(),
            session
        );
        let minimal: BoardPulse = serde_json::from_str(r#"{"open":3}"#).unwrap();
        assert_eq!(
            minimal,
            BoardPulse {
                open: 3,
                ..Default::default()
            }
        );
        assert_eq!(
            serde_json::to_value(minimal).unwrap(),
            serde_json::json!({"board":"","updated_at_ms":0,"open":3,"todo":0,"doing":0,"review":0,"other":0,"done_1h":0,"done_3h":0,"done_12h":0,"loop_armed":false})
        );
    }

    #[test]
    fn shell_agent_wire_label_and_glyph() {
        assert_eq!(
            serde_json::to_string(&AgentKind::Shell).unwrap(),
            "\"shell\""
        );
        assert_eq!(
            serde_json::from_str::<AgentKind>("\"shell\"").unwrap(),
            AgentKind::Shell
        );
        assert_eq!(AgentKind::Shell.label(), "Shell");
        assert_eq!(AgentKind::Shell.glyph(), ">_");
    }

    #[test]
    fn pi_cursor_wire_names_and_labels_are_stable() {
        for (kind, wire, label) in [
            (AgentKind::Pi, "pi", "Pi"),
            (AgentKind::Cursor, "cursor", "Cursor"),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<AgentKind>(&format!("\"{wire}\"")).unwrap(),
                kind
            );
            assert_eq!(kind.label(), label);
            assert!(!kind.glyph().is_empty());
        }
    }

    #[test]
    fn composer_options_roundtrip_and_legacy_requests() {
        let options = SessionOptions {
            model: Some("opus".into()),
            effort: Some(EffortLevel::High),
            permission: Some(PermissionLevel::Auto),
        };
        for request in [
            ClientRequest::SendPrompt {
                client_request_id: None,
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                cwd: None,
                text: "hello".into(),
                options: Some(options.clone()),
            },
            ClientRequest::SteerSession {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                cwd: None,
                text: "hello".into(),
                options: Some(options.clone()),
            },
            ClientRequest::SpawnSession {
                agent: AgentKind::Claude,
                cwd: ".".into(),
                title: None,
                initial_prompt: Some("hello".into()),
                options: Some(options.clone()),
            },
        ] {
            let wire = encode_line(&request).unwrap();
            assert_eq!(decode_line::<ClientRequest>(&wire).unwrap(), request);
            let mut legacy = serde_json::from_str::<serde_json::Value>(&wire).unwrap();
            legacy.as_object_mut().unwrap().remove("options");
            let request = decode_line::<ClientRequest>(&legacy.to_string()).unwrap();
            let options = match &request {
                ClientRequest::SendPrompt { options, .. }
                | ClientRequest::SteerSession { options, .. }
                | ClientRequest::SpawnSession { options, .. } => options,
                _ => unreachable!(),
            };
            assert_eq!(*options, None);
            assert!(!encode_line(&request).unwrap().contains("options"));
        }
        let partial: SessionOptions = serde_json::from_str(r#"{"model":"sonnet"}"#).unwrap();
        assert_eq!(partial.effort, None);
        assert_eq!(partial.permission, None);
        assert!(serde_json::from_str::<SessionOptions>(r#"{"permission":"turbo"}"#).is_err());
    }

    #[test]
    fn build_version_falls_back_to_pkg_version() {
        let ver = build_version();
        assert!(!ver.is_empty());
        assert_eq!(
            ver,
            option_env!("MULTIBOT_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn roundtrip_client_request_and_server_event() {
        let req = ClientRequest::ReadHistory {
            session_id: "sess-1".into(),
            source_path: "/home/u/.claude/projects/p/s.jsonl".into(),
            agent: AgentKind::Claude,
            tail: Some(50),
            before_offset: Some(1024),
            max_bytes: Some(524_288),
            known_probe: Some("deadbeef".into()),
        };
        let encoded = encode_line(&req).unwrap();
        assert!(encoded.ends_with('\n'));
        let decoded: ClientRequest = decode_line(&encoded).unwrap();
        assert_eq!(decoded, req);

        let ev = ServerEvent::HelloAck {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: "0.1.0".into(),
            hostname: "vps-1".into(),
            pid: 42,
            binary_hash: "0123456789ab".into(),
        };
        let encoded_ev = encode_line(&ev).unwrap();
        let decoded_ev: ServerEvent = decode_line(&encoded_ev).unwrap();
        assert_eq!(decoded_ev, ev);
    }

    #[test]
    fn slice1_backward_compat_requests() {
        let hello: ClientRequest =
            decode_line(r#"{"op":"hello","client_version":"0.1.0"}"#).unwrap();
        assert_eq!(
            hello,
            ClientRequest::Hello {
                client_version: "0.1.0".into(),
                queue_snapshots: false,
                bridge_machines: false,
            }
        );

        let ping: ClientRequest = decode_line(r#"{"op":"ping","nonce":1}"#).unwrap();
        assert_eq!(ping, ClientRequest::Ping { nonce: 1 });

        let list1: ClientRequest = decode_line(r#"{"op":"list_sessions","limit":50}"#).unwrap();
        assert_eq!(
            list1,
            ClientRequest::ListSessions {
                limit: Some(50),
                include_archived: None
            }
        );

        let list2: ClientRequest = decode_line(r#"{"op":"list_sessions"}"#).unwrap();
        assert_eq!(
            list2,
            ClientRequest::ListSessions {
                limit: None,
                include_archived: None
            }
        );

        let list3: ClientRequest =
            decode_line(r#"{"op":"list_sessions","include_archived":true}"#).unwrap();
        assert_eq!(
            list3,
            ClientRequest::ListSessions {
                limit: None,
                include_archived: Some(true)
            }
        );

        let read: ClientRequest = decode_line(
            r#"{"op":"read_history","session_id":"s1","source_path":"/p.jsonl","agent":"claude","tail":50}"#,
        )
        .unwrap();
        assert_eq!(
            read,
            ClientRequest::ReadHistory {
                session_id: "s1".into(),
                source_path: "/p.jsonl".into(),
                agent: AgentKind::Claude,
                tail: Some(50),
                before_offset: None,
                max_bytes: None,
                known_probe: None,
            }
        );

        let watch: ClientRequest = decode_line(
            r#"{"op":"watch_session","session_id":"s1","source_path":"/p.jsonl","agent":"codex"}"#,
        )
        .unwrap();
        assert_eq!(
            watch,
            ClientRequest::WatchSession {
                session_id: "s1".into(),
                source_path: "/p.jsonl".into(),
                agent: AgentKind::Codex,
                skip_initial_history: false,
            }
        );

        // Older clients never send the field, and older daemons never receive it.
        let skip: ClientRequest = decode_line(
            r#"{"op":"watch_session","session_id":"s1","source_path":"/p.jsonl","agent":"codex","skip_initial_history":true}"#,
        )
        .unwrap();
        assert_eq!(
            skip,
            ClientRequest::WatchSession {
                session_id: "s1".into(),
                source_path: "/p.jsonl".into(),
                agent: AgentKind::Codex,
                skip_initial_history: true,
            }
        );
        assert_eq!(
            serde_json::to_string(&skip).unwrap(),
            r#"{"op":"watch_session","session_id":"s1","source_path":"/p.jsonl","agent":"codex","skip_initial_history":true}"#
        );
        let legacy: ClientRequest = decode_line(
            r#"{"op":"watch_session","session_id":"s1","source_path":"/p.jsonl","agent":"codex"}"#,
        )
        .unwrap();
        assert!(matches!(
            legacy,
            ClientRequest::WatchSession {
                skip_initial_history: false,
                ..
            }
        ));

        let unwatch_unit: ClientRequest = decode_line(r#"{"op":"unwatch_session"}"#).unwrap();
        assert_eq!(
            unwatch_unit,
            ClientRequest::UnwatchSession { session_id: None }
        );
        assert_eq!(
            serde_json::to_string(&unwatch_unit).unwrap(),
            r#"{"op":"unwatch_session"}"#
        );

        let unwatch_null: ClientRequest =
            decode_line(r#"{"op":"unwatch_session","session_id":null}"#).unwrap();
        assert_eq!(
            unwatch_null,
            ClientRequest::UnwatchSession { session_id: None }
        );

        let unwatch_id: ClientRequest =
            decode_line(r#"{"op":"unwatch_session","session_id":"s1"}"#).unwrap();
        assert_eq!(
            unwatch_id,
            ClientRequest::UnwatchSession {
                session_id: Some("s1".into()),
            }
        );

        let send: ClientRequest = decode_line(
            r#"{"op":"send_prompt","session_id":"s1","agent":"antigravity","cwd":null,"text":"hi"}"#,
        )
        .unwrap();
        assert_eq!(
            send,
            ClientRequest::SendPrompt {
                client_request_id: None,
                session_id: "s1".into(),
                agent: AgentKind::Antigravity,
                cwd: None,
                text: "hi".into(),
                options: None,
            }
        );
    }

    #[test]
    fn slice1_backward_compat_events() {
        let hello_ack: ServerEvent = decode_line(
            r#"{"event":"hello_ack","protocol_version":1,"daemon_version":"0.1.0","hostname":"vps","pid":99}"#,
        )
        .unwrap();
        assert_eq!(
            hello_ack,
            ServerEvent::HelloAck {
                protocol_version: 1,
                daemon_version: "0.1.0".into(),
                hostname: "vps".into(),
                pid: 99,
                binary_hash: String::new(),
            }
        );

        let sessions_ev: ServerEvent = decode_line(
            r#"{"event":"sessions","sessions":[{"id":"s1","agent":"claude","title":"demo","cwd":"/repo","source_path":"/p.jsonl","updated_at_ms":1000,"working":true}]}"#,
        )
        .unwrap();
        match sessions_ev {
            ServerEvent::Sessions { sessions } => {
                assert_eq!(sessions.len(), 1);
                let s = &sessions[0];
                assert_eq!(s.todos_done, 0);
                assert_eq!(s.todos_total, 0);
                assert!(!s.needs_attention);
                assert_eq!(s.last_turn_origin, TurnOrigin::Human);
                assert!(!s.archived);
                assert_eq!(s.last_assistant_id, None);
                assert_eq!(s.last_assistant_preview, None);
                assert_eq!(s.last_assistant_ms, None);
                assert_eq!(s.model, None);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let history_ev: ServerEvent = decode_line(
            r#"{"event":"history","session_id":"s1","messages":[{"id":"m1","role":"user","text":"hello","timestamp_ms":100}]}"#,
        )
        .unwrap();
        match history_ev {
            ServerEvent::History {
                session_id,
                messages,
                oldest_offset,
                latest_offset,
                has_more,
                file_size,
                file_mtime_ms,
                probe_sha256,
                todos,
            } => {
                assert_eq!(session_id, "s1");
                assert_eq!(messages.len(), 1);
                assert!(messages[0].blocks.is_empty());
                assert!(messages[0].todos.is_empty());
                assert_eq!(messages[0].source_byte_range, None);
                assert_eq!(messages[0].quoted_message_id, None);
                assert_eq!(oldest_offset, None);
                assert_eq!(latest_offset, None);
                assert!(!has_more);
                assert_eq!(file_size, None);
                assert_eq!(file_mtime_ms, None);
                assert_eq!(probe_sha256, None);
                assert!(todos.is_empty());
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let append_ev: ServerEvent = decode_line(
            r#"{"event":"history_append","session_id":"s1","messages":[{"id":"m2","role":"assistant","text":"ok","timestamp_ms":200}]}"#,
        )
        .unwrap();
        match append_ev {
            ServerEvent::HistoryAppend {
                latest_offset,
                working,
                todos,
                probe_sha256,
                ..
            } => {
                assert_eq!(latest_offset, None);
                assert_eq!(working, None);
                assert!(todos.is_empty());
                assert_eq!(probe_sha256, None);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn roundtrip_all_rich_blocks_and_new_variants() {
        // Verify multiSelect camelCase alias on PromptQuestion.
        let camel_q: PromptQuestion = serde_json::from_str(
            r#"{"question":"Pick one","header":"Mode","multiSelect":true,"options":[{"label":"Fast","description":"Quick path"}]}"#,
        )
        .unwrap();
        assert!(camel_q.multi_select);

        let rich_msg = ChatMessage {
            id: "m-rich".into(),
            role: MessageRole::Assistant,
            text: "Summary".into(),
            timestamp_ms: Some(123456),
            blocks: vec![
                MessageBlock::Text {
                    text: "Here is the diff".into(),
                },
                MessageBlock::ToolUse {
                    call_id: "call_1".into(),
                    name: "Edit".into(),
                    summary: "Edit src/lib.rs".into(),
                    detail: "replace line 1".into(),
                    status: ToolStatus::Completed,
                    diff: Some(DiffBlock {
                        path: Some("src/lib.rs".into()),
                        added: 2,
                        removed: 1,
                        lines: vec!["-old".into(), "+new1".into(), "+new2".into()],
                        truncated_lines: 0,
                    }),
                    output: Some("ok".into()),
                },
                MessageBlock::Image {
                    url: Some("https://example.com/img.png".into()),
                    local_path: Some("/tmp/img.png".into()),
                    alt: "screenshot".into(),
                },
                MessageBlock::QuestionPrompt {
                    prompt_id: "q1".into(),
                    provider: "claude".into(),
                    questions: vec![camel_q],
                },
            ],
            todos: vec![
                TodoItem {
                    content: "Build".into(),
                    status: TodoStatus::Completed,
                },
                TodoItem {
                    content: "Ship".into(),
                    status: TodoStatus::InProgress,
                },
            ],
            source_byte_range: Some((10, 420)),
            quoted_message_id: Some("m-prev".into()),
        };

        let requests = vec![
            ClientRequest::WatchDirectory,
            ClientRequest::UnwatchDirectory,
            ClientRequest::SwitchShellClient {
                client_id: "desktop-1".into(),
                session_id: "shell-1".into(),
            },
            ClientRequest::InterruptSession {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
            },
            ClientRequest::SteerSession {
                session_id: "s1".into(),
                agent: AgentKind::Codex,
                cwd: Some("/repo".into()),
                text: "focus on tests".into(),
                options: None,
            },
            ClientRequest::ForceSendQueuedPrompt {
                session_id: "s1".into(),
                message_id: "q-1".into(),
            },
            ClientRequest::CancelQueuedPrompt {
                session_id: "s1".into(),
                message_id: "q-1".into(),
            },
            ClientRequest::SpawnSession {
                agent: AgentKind::Antigravity,
                cwd: "/repo".into(),
                title: Some("New chat".into()),
                initial_prompt: Some("hello".into()),
                options: None,
            },
            ClientRequest::RenameSession {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: "/p.jsonl".into(),
                title: "Renamed".into(),
            },
            ClientRequest::SetSessionOptions {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: Some("/p.jsonl".into()),
                options: SessionOptions {
                    model: Some("opus".into()),
                    effort: Some(EffortLevel::High),
                    permission: None,
                },
            },
            ClientRequest::SetSessionProactive {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: Some("/p.jsonl".into()),
                proactive: Some(ProactiveConfig {
                    enabled: true,
                    interval_mins: PROACTIVE_DEFAULT_INTERVAL_MINS,
                    goal: "Watch failing CI".into(),
                    last_run_ms: Some(1),
                    next_run_ms: Some(2),
                }),
                run_now: true,
            },
            ClientRequest::SetSessionProactive {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: None,
                proactive: None,
                run_now: false,
            },
            ClientRequest::ArchiveSession {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: "/p.jsonl".into(),
                kill_process: true,
            },
            ClientRequest::UnarchiveSession {
                session_id: "s1".into(),
            },
            ClientRequest::RewindSession {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: "/p.jsonl".into(),
                message_id: "m-user-2".into(),
            },
            ClientRequest::SearchHistory {
                request_id: "req-1".into(),
                session_id: "s1".into(),
                source_path: "/p.jsonl".into(),
                agent: AgentKind::Claude,
                query: "needle".into(),
            },
            ClientRequest::ListCommands {
                agent: AgentKind::Claude,
                cwd: Some("/repo".into()),
            },
            ClientRequest::VoiceTurn {
                request_id: "voice-1".into(),
                target_session_id: "s1".into(),
                prompt: "Is option two ready?".into(),
                cwd: Some("/repo".into()),
                model: Some("opus".into()),
                effort: Some("medium".into()),
                images: vec![VoiceTurnImage {
                    media_type: "image/png".into(),
                    data_base64: "iVBORw0KGgo=".into(),
                    label: None,
                }],
            },
        ];
        for req in requests {
            let line = encode_line(&req).unwrap();
            let decoded: ClientRequest = decode_line(&line).unwrap();
            assert_eq!(decoded, req);
        }

        let summary = SessionSummary {
            id: "s1".into(),
            native_session_id: Some("6a127764-6968-4554-a487-4f3ddafe62bf".into()),
            agent: AgentKind::Claude,
            title: "Rich session".into(),
            cwd: Some("/repo".into()),
            cwd_exists: Some(true),
            repo_favicon_hash: None,
            source_path: "/p.jsonl".into(),
            updated_at_ms: 999,
            working: false,
            subworkers: Vec::new(),
            board_pulse: None,
            proactive: None,
            shell_attached: None,
            last_assistant_id: Some("m-rich".into()),
            last_assistant_preview: Some("Summary".into()),
            last_assistant_ms: Some(123456),
            todos_done: 1,
            todos_total: 2,
            needs_attention: true,
            last_turn_origin: TurnOrigin::CrossSession,
            last_human_input_ms: Some(124_000),
            escalation: Some(EscalationSignal::Notify),
            waiting_for_permission: false,
            effective_permission: None,
            full_access_disabled: false,
            blocked_reason: None,
            archived: false,
            archive_kill_process: false,
            model: Some("claude-opus".into()),
            effort: Some(EffortLevel::High),
            context_tokens: Some(42_000),
            context_limit: Some(200_000),
            workspace: Some("Yeo UX".into()),
        };

        let events = vec![
            ServerEvent::History {
                session_id: "s1".into(),
                messages: vec![rich_msg.clone()],
                oldest_offset: Some(0),
                latest_offset: Some(512),
                has_more: true,
                file_size: Some(2048),
                file_mtime_ms: Some(123456),
                probe_sha256: Some("abc123".into()),
                todos: rich_msg.todos.clone(),
            },
            ServerEvent::SessionUpdated {
                session: summary.clone(),
            },
            ServerEvent::SessionSpawned { session: summary },
            ServerEvent::SessionArchived {
                session_id: "s1".into(),
                archived: true,
            },
            ServerEvent::SessionInterrupted {
                session_id: "s1".into(),
                ok: true,
                detail: "SIGINT".into(),
            },
            ServerEvent::PromptStatus {
                session_id: "s1".into(),
                message_id: "q-1".into(),
                status: "queued".into(),
                detail: String::new(),
                preview: None,
            },
            ServerEvent::SearchResults {
                request_id: "req-1".into(),
                session_id: "s1".into(),
                hits: vec![SearchHit {
                    message_id: "m-rich".into(),
                    byte_offset: 10,
                    snippet: "needle found".into(),
                    role: MessageRole::Assistant,
                }],
                truncated: false,
            },
            ServerEvent::Commands {
                agent: AgentKind::Claude,
                cwd: Some("/repo".into()),
                items: vec![SlashCommandItem {
                    name: "compact".into(),
                    description: "Compact context".into(),
                    trigger: "/".into(),
                    source: "builtin".into(),
                    opens_in_terminal: false,
                }],
            },
            ServerEvent::VoiceTurnReply {
                request_id: "voice-1".into(),
                reply: "All set, option two is sent.".into(),
                error: None,
            },
            ServerEvent::VoiceTurnReply {
                request_id: "voice-2".into(),
                reply: String::new(),
                error: Some("No supported voice turn agent (claude or codex) is installed on this host.".into()),
            },
            ServerEvent::SessionRewound {
                session_id: "s1".into(),
                agent: AgentKind::Claude,
                source_path: "/p.jsonl".into(),
                restored_text: "try again".into(),
                new_session_id: None,
                new_source_path: None,
            },
            ServerEvent::SessionRewound {
                session_id: "s1".into(),
                agent: AgentKind::Antigravity,
                source_path: "/h.jsonl".into(),
                restored_text: "try again".into(),
                new_session_id: Some("s2".into()),
                new_source_path: Some("/h-r1.jsonl".into()),
            },
        ];
        for ev in events {
            let line = encode_line(&ev).unwrap();
            let decoded: ServerEvent = decode_line(&line).unwrap();
            assert_eq!(decoded, ev);
        }
    }

    #[test]
    fn slash_command_item_default_matches_serde_default() {
        assert_eq!(SlashCommandItem::default().trigger, "/");
        let decoded: SlashCommandItem = serde_json::from_str(r#"{"name":"plan"}"#).unwrap();
        assert_eq!(decoded.trigger, "/");
        assert_eq!(
            decoded,
            SlashCommandItem {
                name: "plan".into(),
                ..SlashCommandItem::default()
            }
        );
    }

    #[test]
    fn rewind_wire_messages_roundtrip() {
        let request = ClientRequest::RewindSession {
            session_id: "s1".into(),
            agent: AgentKind::Codex,
            source_path: "/r.jsonl".into(),
            message_id: "codex-120".into(),
        };
        let line = encode_line(&request).unwrap();
        assert!(line.contains(r#""op":"rewind_session""#));
        assert_eq!(decode_line::<ClientRequest>(&line).unwrap(), request);

        let in_place = ServerEvent::SessionRewound {
            session_id: "s1".into(),
            agent: AgentKind::Claude,
            source_path: "/p.jsonl".into(),
            restored_text: "second prompt".into(),
            new_session_id: None,
            new_source_path: None,
        };
        let json = encode_line(&in_place).unwrap();
        assert!(json.contains(r#""event":"session_rewound""#));
        assert!(!json.contains("new_session_id") && !json.contains("new_source_path"));
        assert_eq!(decode_line::<ServerEvent>(&json).unwrap(), in_place);

        let moved = ServerEvent::SessionRewound {
            session_id: "s1".into(),
            agent: AgentKind::Antigravity,
            source_path: "/h.jsonl".into(),
            restored_text: "second prompt".into(),
            new_session_id: Some("s2".into()),
            new_source_path: Some("/h-r1.jsonl".into()),
        };
        let json = encode_line(&moved).unwrap();
        assert_eq!(decode_line::<ServerEvent>(&json).unwrap(), moved);
    }

    #[test]
    fn only_transcript_harnesses_support_rewind() {
        assert!(AgentKind::Claude.supports_rewind());
        assert!(AgentKind::Antigravity.supports_rewind());
        assert!(AgentKind::Codex.supports_rewind());
        assert!(!AgentKind::Shell.supports_rewind());
        assert!(!AgentKind::Pi.supports_rewind());
        assert!(!AgentKind::Cursor.supports_rewind());
    }

    #[test]
    fn voice_turn_wire_messages_roundtrip() {
        let request = ClientRequest::VoiceTurn {
            request_id: "voice-9".into(),
            target_session_id: "s1".into(),
            prompt: "Read me the last update".into(),
            cwd: None,
            model: None,
            effort: None,
            images: Vec::new(),
        };
        let line = encode_line(&request).unwrap();
        for field in ["cwd", "model", "effort", "images"] {
            assert!(!line.contains(field), "{field} must be omitted: {line}");
        }
        let decoded: ClientRequest = decode_line(&line).unwrap();
        assert_eq!(decoded, request);
        let from_old_client: ClientRequest = decode_line(
            r#"{"op":"voice_turn","request_id":"voice-9","target_session_id":"s1","prompt":"Read me the last update"}"#,
        )
        .unwrap();
        assert_eq!(from_old_client, request);

        let with_options = ClientRequest::VoiceTurn {
            request_id: "voice-10".into(),
            target_session_id: "s1".into(),
            prompt: "What does the README say?".into(),
            cwd: Some("/repo".into()),
            model: Some("sonnet".into()),
            effort: Some("low".into()),
            images: vec![
                VoiceTurnImage {
                    media_type: "image/png".into(),
                    data_base64: "iVBORw0KGgo=".into(),
                    label: Some("screenshot pasted in composer".into()),
                },
                VoiceTurnImage {
                    media_type: "image/jpeg".into(),
                    data_base64: "/9j/".into(),
                    label: None,
                },
            ],
        };
        let line = encode_line(&with_options).unwrap();
        assert_eq!(line.matches("\"label\"").count(), 1, "{line}");
        let decoded: ClientRequest = decode_line(&line).unwrap();
        assert_eq!(decoded, with_options);

        let ok = ServerEvent::VoiceTurnReply {
            request_id: "voice-9".into(),
            reply: "All set, option two is sent.".into(),
            error: None,
        };
        let ok_json = encode_line(&ok).unwrap();
        assert!(!ok_json.contains("error"));
        let decoded_ok: ServerEvent = decode_line(&ok_json).unwrap();
        assert_eq!(decoded_ok, ok);

        let failed = ServerEvent::VoiceTurnReply {
            request_id: "voice-10".into(),
            reply: String::new(),
            error: Some(
                "No supported voice turn agent (claude or codex) is installed on this host."
                    .into(),
            ),
        };
        let failed_json = encode_line(&failed).unwrap();
        let decoded_failed: ServerEvent = decode_line(&failed_json).unwrap();
        assert_eq!(decoded_failed, failed);
        let missing_error: ServerEvent =
            decode_line(r#"{"event":"voice_turn_reply","request_id":"v","reply":"hi"}"#)
                .unwrap();
        assert_eq!(
            missing_error,
            ServerEvent::VoiceTurnReply {
                request_id: "v".into(),
                reply: "hi".into(),
                error: None,
            }
        );
    }

    #[test]
    fn voice_transcript_wire_messages_roundtrip() {
        let request = ClientRequest::SaveVoiceTranscript {
            session_id: "s1".into(),
            session_title: "Release train".into(),
            turns: vec![
                VoiceTranscriptEntry {
                    role: "user".into(),
                    text: "Is it live?".into(),
                    session_title: Some("Release train".into()),
                },
                VoiceTranscriptEntry {
                    role: "assistant".into(),
                    text: "Yes.".into(),
                    session_title: None,
                },
            ],
        };
        let line = encode_line(&request).unwrap();
        assert!(line.contains(r#""op":"save_voice_transcript""#), "{line}");
        assert!(line.contains(r#"{"role":"assistant","text":"Yes."}"#), "{line}");
        assert_eq!(decode_line::<ClientRequest>(&line).unwrap(), request);

        let event = ServerEvent::VoiceTranscriptSaved {
            session_id: "s1".into(),
            transcript_id: "vc-1".into(),
            turn_count: 2,
            saved_at_ms: 42,
        };
        let line = encode_line(&event).unwrap();
        assert!(line.contains(r#""event":"voice_transcript_saved""#), "{line}");
        assert_eq!(decode_line::<ServerEvent>(&line).unwrap(), event);
    }

    #[test]
    fn voice_transcript_fyi_never_reaches_the_queue_preview() {
        let sent = format!(
            "{VOICE_TRANSCRIPT_FYI_HEADER}\nUser: hello\n{VOICE_TRANSCRIPT_FYI_FOOTER}\n\nShip it"
        );
        assert_eq!(strip_voice_transcript_fyi(&sent), "Ship it");
        assert_eq!(queued_prompt_preview(&sent), "Ship it");
        assert_eq!(strip_voice_transcript_fyi("Ship it"), "Ship it");
        let unterminated = format!("{VOICE_TRANSCRIPT_FYI_HEADER}\nUser: hello");
        assert_eq!(strip_voice_transcript_fyi(&unterminated), unterminated);
    }
}

#[cfg(test)]
mod host_helper_tests {
    use super::*;
    use serde_json::json;

    fn request(command: HostHelperCommand) -> ClientRequest {
        ClientRequest::HostHelper {
            id: "h1".into(),
            command,
        }
    }

    #[test]
    fn requests_roundtrip_with_snake_case_cmd_tags() {
        let cases = [
            (HostHelperCommand::Status, json!({"cmd": "status"})),
            (
                HostHelperCommand::Shell {
                    command: "Get-Date".into(),
                    timeout_secs: Some(5),
                },
                json!({"cmd": "shell", "command": "Get-Date", "timeout_secs": 5}),
            ),
            (
                HostHelperCommand::Ps {
                    sort: Some("cpu".into()),
                    limit: Some(3),
                    name: Some("multibot".into()),
                },
                json!({"cmd": "ps", "sort": "cpu", "limit": 3, "name": "multibot"}),
            ),
            (
                HostHelperCommand::Read {
                    path: "C:\\app.log".into(),
                    tail: Some(10),
                    grep: Some("error".into()),
                },
                json!({"cmd": "read", "path": "C:\\app.log", "tail": 10, "grep": "error"}),
            ),
            (
                HostHelperCommand::Ls { path: "C:\\".into() },
                json!({"cmd": "ls", "path": "C:\\"}),
            ),
            (
                HostHelperCommand::Clip {
                    set: Some("hi".into()),
                },
                json!({"cmd": "clip", "set": "hi"}),
            ),
            (HostHelperCommand::Screenshot, json!({"cmd": "screenshot"})),
            (
                HostHelperCommand::Notify {
                    message: "Done".into(),
                    title: Some("Build".into()),
                },
                json!({"cmd": "notify", "message": "Done", "title": "Build"}),
            ),
            (
                HostHelperCommand::SessionsList,
                json!({"cmd": "sessions_list"}),
            ),
            (
                HostHelperCommand::SessionsSend {
                    from: "VPS Contabo:abc".into(),
                    target: "Laptop chat".into(),
                    text: "ping".into(),
                    depth: 2,
                },
                json!({"cmd": "sessions_send", "from": "VPS Contabo:abc",
                    "target": "Laptop chat", "text": "ping", "depth": 2}),
            ),
        ];
        for (command, wire) in cases {
            let request = request(command);
            let line = encode_line(&request).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap(),
                json!({"op": "host_helper", "id": "h1", "command": wire})
            );
            assert_eq!(decode_line::<ClientRequest>(&line).unwrap(), request);
        }
    }

    #[test]
    fn optional_request_fields_may_be_absent() {
        let cases = [
            (
                json!({"cmd": "shell", "command": "Get-Date"}),
                HostHelperCommand::Shell {
                    command: "Get-Date".into(),
                    timeout_secs: None,
                },
            ),
            (
                json!({"cmd": "ps"}),
                HostHelperCommand::Ps {
                    sort: None,
                    limit: None,
                    name: None,
                },
            ),
            (
                json!({"cmd": "read", "path": "a"}),
                HostHelperCommand::Read {
                    path: "a".into(),
                    tail: None,
                    grep: None,
                },
            ),
            (json!({"cmd": "clip"}), HostHelperCommand::Clip { set: None }),
            (
                json!({"cmd": "notify", "message": "Done"}),
                HostHelperCommand::Notify {
                    message: "Done".into(),
                    title: None,
                },
            ),
        ];
        for (wire, command) in cases {
            let line = json!({"op": "host_helper", "id": "h1", "command": wire}).to_string();
            assert_eq!(decode_line::<ClientRequest>(&line).unwrap(), request(command));
        }
    }

    #[test]
    fn results_roundtrip_and_omit_absent_fields() {
        let ok = ServerEvent::HostHelperResult {
            id: "h1".into(),
            ok: true,
            data: Some(json!({"stdout": "ok"})),
            error: None,
        };
        let line = encode_line(&ok).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap(),
            json!({"event": "host_helper_result", "id": "h1", "ok": true, "data": {"stdout": "ok"}})
        );
        assert_eq!(decode_line::<ServerEvent>(&line).unwrap(), ok);

        let refused = ServerEvent::HostHelperResult {
            id: "h2".into(),
            ok: false,
            data: None,
            error: Some("host helper is disabled on this daemon".into()),
        };
        let line = encode_line(&refused).unwrap();
        assert!(!line.contains("data"));
        assert_eq!(decode_line::<ServerEvent>(&line).unwrap(), refused);
    }

    #[test]
    fn bridge_messages_roundtrip() {
        let requests = [
            (
                ClientRequest::HostHelperRegister {
                    machine: "valp1gen7".into(),
                    os: "windows".into(),
                    arch: "x86_64".into(),
                    daemon_version: "0.1.9".into(),
                },
                json!({"op": "host_helper_register", "machine": "valp1gen7", "os": "windows",
                    "arch": "x86_64", "daemon_version": "0.1.9"}),
            ),
            (
                ClientRequest::HostHelperUnregister {
                    machine: "valp1gen7".into(),
                },
                json!({"op": "host_helper_unregister", "machine": "valp1gen7"}),
            ),
            (
                ClientRequest::HostHelperReply {
                    id: "c1".into(),
                    ok: true,
                    data: Some(json!({"pid": 7})),
                    error: None,
                },
                json!({"op": "host_helper_reply", "id": "c1", "ok": true, "data": {"pid": 7}}),
            ),
            (
                ClientRequest::HostHelperReply {
                    id: "c2".into(),
                    ok: false,
                    data: None,
                    error: Some("no".into()),
                },
                json!({"op": "host_helper_reply", "id": "c2", "ok": false, "error": "no"}),
            ),
            (
                ClientRequest::BridgeStreamData {
                    channel_id: "s1".into(),
                    line: r#"{"event":"pong"}"#.into(),
                },
                json!({"op": "bridge_stream_data", "channel_id": "s1",
                    "line": "{\"event\":\"pong\"}"}),
            ),
            (
                ClientRequest::BridgeStreamClose {
                    channel_id: "s1".into(),
                },
                json!({"op": "bridge_stream_close", "channel_id": "s1"}),
            ),
        ];
        for (request, wire) in requests {
            let line = encode_line(&request).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap(),
                wire
            );
            assert_eq!(decode_line::<ClientRequest>(&line).unwrap(), request);
        }

        let events = [
            (
                ServerEvent::HostHelperCall {
                    id: "c1".into(),
                    machine: "valp1gen7".into(),
                    command: HostHelperCommand::Status,
                },
                json!({"event": "host_helper_call", "id": "c1", "machine": "valp1gen7",
                    "command": {"cmd": "status"}}),
            ),
            (
                ServerEvent::BridgeMachines {
                    machines: vec![BridgeMachineInfo {
                        machine: "valp1gen7".into(),
                        os: "windows".into(),
                        arch: "x86_64".into(),
                        daemon_version: "0.1.9".into(),
                        connected_at_ms: 7,
                    }],
                },
                json!({"event": "bridge_machines", "machines": [{"machine": "valp1gen7",
                    "os": "windows", "arch": "x86_64", "daemon_version": "0.1.9",
                    "connected_at_ms": 7}]}),
            ),
            (
                ServerEvent::BridgeStreamOpen {
                    channel_id: "s1".into(),
                },
                json!({"event": "bridge_stream_open", "channel_id": "s1"}),
            ),
            (
                ServerEvent::BridgeStreamData {
                    channel_id: "s1".into(),
                    line: r#"{"op":"ping"}"#.into(),
                },
                json!({"event": "bridge_stream_data", "channel_id": "s1",
                    "line": "{\"op\":\"ping\"}"}),
            ),
            (
                ServerEvent::BridgeStreamClose {
                    channel_id: "s1".into(),
                },
                json!({"event": "bridge_stream_close", "channel_id": "s1"}),
            ),
        ];
        for (event, wire) in events {
            let line = encode_line(&event).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap(),
                wire
            );
            assert_eq!(decode_line::<ServerEvent>(&line).unwrap(), event);
        }
    }

    #[test]
    fn bridge_machines_are_opt_in() {
        let hello = |bridge_machines| ClientRequest::Hello {
            client_version: "0.1.0".into(),
            queue_snapshots: false,
            bridge_machines,
        };
        let line = encode_line(&hello(true)).unwrap();
        assert!(line.contains("\"bridge_machines\":true"), "{line}");
        assert_eq!(decode_line::<ClientRequest>(&line).unwrap(), hello(true));

        let old = r#"{"op":"hello","client_version":"0.1.0"}"#;
        assert_eq!(decode_line::<ClientRequest>(old).unwrap(), hello(false));
        assert_eq!(encode_line(&hello(false)).unwrap().trim(), old);
    }

    #[test]
    fn machine_names_compare_without_case_or_padding() {
        assert_eq!(normalize_machine_name(" VALP1GEN7\r\n"), "valp1gen7");
        let local = local_machine_name();
        assert!(!local.is_empty());
        assert_eq!(normalize_machine_name(&local), local);
    }
}

#[cfg(test)]
mod browser_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_commands_and_responses_roundtrip() {
        let commands = vec![
            BrowserCommand::Navigate {
                url: "https://example.com".into(),
            },
            BrowserCommand::Tabs,
            BrowserCommand::ActivateTab {
                target_id: "page-a".into(),
            },
            BrowserCommand::Eval {
                expression: "1 + 1".into(),
            },
            BrowserCommand::ReadText,
            BrowserCommand::Click {
                selector: "#submit".into(),
            },
            BrowserCommand::Type {
                selector: "input".into(),
                text: "quotes \" and \n".into(),
            },
            BrowserCommand::Screenshot,
            BrowserCommand::RawCdp {
                method: "Runtime.evaluate".into(),
                params: json!({"expression":"1"}),
            },
            BrowserCommand::NewTab { url: None },
            BrowserCommand::NewTab {
                url: Some("https://example.com".into()),
            },
            BrowserCommand::CloseTab {
                target_id: "page-a".into(),
            },
        ];
        for command in commands {
            let event = ServerEvent::BrowserCommand {
                request_id: 42,
                session_id: "a".into(),
                binding_id: "instance".into(),
                command,
            };
            assert_eq!(
                decode_line::<ServerEvent>(&serde_json::to_string(&event).unwrap()).unwrap(),
                event
            );
        }
        let legacy_tab: BrowserTarget = serde_json::from_value(json!({
            "target_id":"old", "url":"about:blank", "title":"Old client"
        }))
        .unwrap();
        assert!(!legacy_tab.active);
        for response in [
            BrowserResponse::Value {
                value: json!({"data":"png"}),
            },
            BrowserResponse::Tabs {
                tabs: vec![BrowserTarget {
                    target_id: "page-a".into(),
                    url: "about:blank".into(),
                    title: "A".into(),
                    active: true,
                    human: false,
                }],
            },
            BrowserResponse::Error {
                message: "Not bound".into(),
            },
        ] {
            let request = ClientRequest::BrowserResult {
                request_id: 42,
                binding_id: "instance".into(),
                response,
            };
            assert_eq!(
                decode_line::<ClientRequest>(&serde_json::to_string(&request).unwrap()).unwrap(),
                request
            );
        }
    }
}

#[cfg(test)]
mod handover_tests {
    use super::*;
    #[test]
    fn switch_wire_preserves_identity_and_bounds_recent_context() {
        let messages: Vec<_> = (0..100)
            .map(|i| ChatMessage {
                text: format!("{i} {}", "é".repeat(5000)),
                role: MessageRole::User,
                ..Default::default()
            })
            .collect();
        let context = HandoverContext::from_messages(&messages);
        assert!(context.turns.len() <= 24);
        assert!(
            context
                .turns
                .iter()
                .map(|t| t.text.chars().count())
                .sum::<usize>()
                <= 16_000
        );
        assert!(context.turns.last().unwrap().text.starts_with("99 "));
        let session = SessionSummary {
            id: "stable".into(),
            title: "My chat".into(),
            cwd: Some("/repo".into()),
            workspace: Some("Work".into()),
            ..Default::default()
        };
        let request = ClientRequest::SwitchHarness {
            session: session.clone(),
            target: HarnessChoice::defaults()[1].clone(),
            context,
        };
        assert_eq!(
            decode_line::<ClientRequest>(&encode_line(&request).unwrap()).unwrap(),
            request
        );
        let ClientRequest::SwitchHarness {
            session: actual, ..
        } = request
        else {
            unreachable!()
        };
        assert_eq!(actual, session);
    }

    fn message(role: MessageRole, text: &str) -> ChatMessage {
        ChatMessage {
            role,
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn fork_context_ends_at_the_last_assistant_reply() {
        let user = |text| message(MessageRole::User, text);
        let assistant = |text| message(MessageRole::Assistant, text);
        let in_blocks = ChatMessage {
            blocks: vec![MessageBlock::Text {
                text: "Answer".into(),
            }],
            ..assistant("")
        };
        for (messages, expected) in [
            (
                vec![user("Ask"), assistant("Answer"), user("Pending")],
                vec!["Ask", "Answer"],
            ),
            (
                vec![user("Ask"), in_blocks, user("Pending"), assistant("")],
                vec!["Ask", "Answer"],
            ),
            (vec![user("Ask"), assistant("Answer")], vec!["Ask", "Answer"]),
            (vec![user("One"), user("Two")], vec!["One", "Two"]),
            (vec![], vec![]),
        ] {
            let context = HandoverContext::from_messages_up_to_last_assistant(&messages);
            let texts: Vec<_> = context.turns.iter().map(|t| t.text.as_str()).collect();
            assert_eq!(texts, expected);
        }
    }

    #[test]
    fn fork_messages_round_trip() {
        let session = SessionSummary {
            id: "source".into(),
            ..Default::default()
        };
        for (title, options) in [
            (None, None),
            (
                Some("Try Sonnet".to_string()),
                Some(SessionOptions {
                    model: Some("sonnet".into()),
                    ..Default::default()
                }),
            ),
        ] {
            let request = ClientRequest::ForkSession {
                session: session.clone(),
                context: HandoverContext { turns: Vec::new() },
                title,
                options,
            };
            let line = encode_line(&request).unwrap();
            assert!(line.contains("\"op\":\"fork_session\""), "{line}");
            assert_eq!(decode_line::<ClientRequest>(&line).unwrap(), request);
        }
        let event = ServerEvent::SessionForked {
            source_id: "source".into(),
            session,
        };
        let line = encode_line(&event).unwrap();
        assert!(line.contains("\"event\":\"session_forked\""), "{line}");
        assert_eq!(decode_line::<ServerEvent>(&line).unwrap(), event);
    }
}

#[cfg(test)]
mod crash_tests {
    use super::*;
    #[test]
    fn crash_messages_round_trip() {
        let request = ClientRequest::ReportCrash {
            report_id: "crash-123-4".into(),
            payload_json: "{\"kind\":\"panic\"}".into(),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            serde_json::from_str::<ClientRequest>(&json).unwrap(),
            request
        );
        let event = ServerEvent::CrashRecorded {
            report_id: "crash-123-4".into(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<ServerEvent>(&json).unwrap(), event);
    }
}

#[cfg(test)]
mod project_dir_tests {
    use super::*;

    #[test]
    fn project_dir_messages_round_trip_and_default_missing_directories() {
        let request = ClientRequest::ListProjectDirs;
        assert_eq!(
            encode_line(&request).unwrap(),
            "{\"op\":\"list_project_dirs\"}\n"
        );
        assert_eq!(
            decode_line::<ClientRequest>(&encode_line(&request).unwrap()).unwrap(),
            request
        );
        let event = ServerEvent::ProjectDirs {
            directories: vec!["/projects/unused".into()],
            git_remotes: std::collections::BTreeMap::from([(
                "/projects/unused".to_string(),
                "https://github.com/valentinyeo/multiprompt.git".to_string(),
            )]),
            github_repos: Vec::new(),
        };
        assert_eq!(
            decode_line::<ServerEvent>(&encode_line(&event).unwrap()).unwrap(),
            event
        );
        assert_eq!(
            decode_line::<ServerEvent>(r#"{"event":"project_dirs"}"#).unwrap(),
            ServerEvent::ProjectDirs {
                directories: Vec::new(),
                git_remotes: std::collections::BTreeMap::new(),
                github_repos: Vec::new(),
            }
        );
        assert_eq!(
            decode_line::<ServerEvent>(
                r#"{"event":"project_dirs","directories":["/projects/legacy"]}"#
            )
            .unwrap(),
            ServerEvent::ProjectDirs {
                directories: vec!["/projects/legacy".into()],
                git_remotes: std::collections::BTreeMap::new(),
                github_repos: Vec::new(),
            }
        );
    }

    #[test]
    fn project_dirs_round_trips_github_repos_and_defaults_when_omitted() {
        let repos = vec![
            GitHubRepoSummary {
                name_with_owner: "valentinyeo/multiprompt".into(),
                url: "https://github.com/valentinyeo/multiprompt".into(),
                description: "Multi agent chat workspace".into(),
                is_private: true,
                updated_at: Some("2026-11-26T10:00:00Z".into()),
            },
            GitHubRepoSummary {
                name_with_owner: "valentinyeo/calorie-mcp".into(),
                url: "https://github.com/valentinyeo/calorie-mcp".into(),
                description: String::new(),
                is_private: false,
                updated_at: None,
            },
        ];
        let event = ServerEvent::ProjectDirs {
            directories: vec!["/projects/unused".into()],
            git_remotes: std::collections::BTreeMap::new(),
            github_repos: repos.clone(),
        };
        let line = encode_line(&event).unwrap();
        assert!(line.contains("\"github_repos\""));
        assert_eq!(decode_line::<ServerEvent>(&line).unwrap(), event);

        // An omitted field decodes to an empty list, and an empty list is left off the wire.
        let legacy = decode_line::<ServerEvent>(r#"{"event":"project_dirs"}"#).unwrap();
        assert_eq!(
            legacy,
            ServerEvent::ProjectDirs {
                directories: Vec::new(),
                git_remotes: std::collections::BTreeMap::new(),
                github_repos: Vec::new(),
            }
        );
        let encoded = encode_line(&legacy).unwrap();
        assert!(!encoded.contains("github_repos"));
    }

    #[test]
    fn create_project_dir_round_trips_with_and_without_clone_url() {
        let request = ClientRequest::CreateProjectDir {
            name: "calorie-mcp".into(),
            clone_url: None,
        };
        assert_eq!(
            encode_line(&request).unwrap(),
            "{\"op\":\"create_project_dir\",\"name\":\"calorie-mcp\"}\n"
        );
        assert_eq!(
            decode_line::<ClientRequest>(&encode_line(&request).unwrap()).unwrap(),
            request
        );
        let request = ClientRequest::CreateProjectDir {
            name: String::new(),
            clone_url: Some("git@github.com:valentinyeo/calorie-mcp.git".into()),
        };
        assert_eq!(
            decode_line::<ClientRequest>(&encode_line(&request).unwrap()).unwrap(),
            request
        );
    }

    #[test]
    fn project_dir_ready_round_trips() {
        let event = ServerEvent::ProjectDirReady {
            path: "/home/dev/projects/calorie-mcp".into(),
            created: true,
            cloned: true,
        };
        assert_eq!(
            decode_line::<ServerEvent>(&encode_line(&event).unwrap()).unwrap(),
            event
        );
        assert_eq!(
            decode_line::<ServerEvent>(r#"{"event":"project_dir_ready","path":"/p/x"}"#)
                .unwrap(),
            ServerEvent::ProjectDirReady {
                path: "/p/x".into(),
                created: false,
                cloned: false,
            }
        );
    }
}

#[cfg(test)]
mod peer_tests {
    use super::*;

    fn host() -> PeerHost {
        PeerHost {
            name: "VPS Hetzner".into(),
            hostname: "hetzner.example".into(),
            user: "dev".into(),
            port: 2222,
            identity_file: None,
        }
    }

    #[test]
    fn sync_peers_round_trips_and_defaults_the_port() {
        let request = ClientRequest::SyncPeers {
            self_name: "VPS Contabo".into(),
            peers: vec![host()],
        };
        assert_eq!(
            decode_line::<ClientRequest>(&encode_line(&request).unwrap()).unwrap(),
            request
        );
        assert_eq!(
            decode_line::<ClientRequest>(
                r#"{"op":"sync_peers","self_name":"VPS Contabo","peers":[{"name":"VPS Hetzner","hostname":"hetzner.example","user":"dev","port":2222}]}"#
            )
            .unwrap(),
            request
        );
        assert_eq!(
            decode_line::<ClientRequest>(
                r#"{"op":"sync_peers","self_name":"VPS Contabo","peers":[{"name":"VPS Hetzner","hostname":"hetzner.example","user":"dev"}]}"#
            )
            .unwrap(),
            ClientRequest::SyncPeers {
                self_name: "VPS Contabo".into(),
                peers: vec![PeerHost {
                    port: 22,
                    ..host()
                }],
            }
        );
        let keyed = PeerHost {
            identity_file: Some("C:/Users/dev/.ssh/key".into()),
            ..host()
        };
        let wire = serde_json::to_string(&keyed).unwrap();
        assert!(wire.contains(r#""identity_file":"C:/Users/dev/.ssh/key""#), "{wire}");
        assert_eq!(serde_json::from_str::<PeerHost>(&wire).unwrap(), keyed);
        assert!(!serde_json::to_string(&host()).unwrap().contains("identity_file"));
    }
}

#[cfg(test)]
mod correlation_tests {
    use super::*;

    #[test]
    fn prompt_correlation_is_additive_and_old_wire_is_unchanged() {
        let request: ClientRequest = serde_json::from_str(
            r#"{"op":"send_prompt","session_id":"s1","agent":"claude","text":"hello"}"#,
        )
        .unwrap();
        assert!(matches!(
            request,
            ClientRequest::SendPrompt {
                client_request_id: None,
                ..
            }
        ));
        let event = ServerEvent::SendAccepted {
            session_id: "s1".into(),
            detail: "sent".into(),
            queue_id: None,
            client_request_id: None,
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"event":"send_accepted","session_id":"s1","detail":"sent"})
        );
        let event = ServerEvent::SendAccepted {
            session_id: "s1".into(),
            detail: "queued".into(),
            queue_id: Some("q1".into()),
            client_request_id: Some("r1".into()),
        };
        let wire = encode_line(&event).unwrap();
        assert!(
            matches!(decode_line::<ServerEvent>(&wire).unwrap(), ServerEvent::SendAccepted { queue_id: Some(q), client_request_id: Some(r), .. } if q == "q1" && r == "r1")
        );
    }

    #[test]
    fn prompt_status_preview_is_additive_and_old_wire_is_unchanged() {
        let old: ServerEvent = decode_line(
            r#"{"event":"prompt_status","session_id":"s1","message_id":"q1","status":"queued","detail":"queued behind active turn"}"#,
        )
        .unwrap();
        assert!(matches!(old, ServerEvent::PromptStatus { preview: None, .. }));
        let event = ServerEvent::PromptStatus {
            session_id: "s1".into(),
            message_id: "q1".into(),
            status: "sent".into(),
            detail: String::new(),
            preview: None,
        };
        assert!(!encode_line(&event).unwrap().contains("preview"));
        let event = ServerEvent::PromptStatus {
            session_id: "s1".into(),
            message_id: "q1".into(),
            status: "queued".into(),
            detail: "queued behind active turn".into(),
            preview: Some("Fix the tray".into()),
        };
        assert!(matches!(
            decode_line::<ServerEvent>(&encode_line(&event).unwrap()).unwrap(),
            ServerEvent::PromptStatus { preview: Some(p), detail, .. } if p == "Fix the tray" && detail == "queued behind active turn"
        ));
    }

    #[test]
    fn prompt_queue_snapshot_is_opt_in_and_unknown_events_decode() {
        let hello = ClientRequest::Hello {
            client_version: "0.1.0".into(),
            queue_snapshots: true,
            bridge_machines: false,
        };
        assert_eq!(decode_line::<ClientRequest>(&encode_line(&hello).unwrap()).unwrap(), hello);
        let old_hello = ClientRequest::Hello {
            client_version: "0.1.0".into(),
            queue_snapshots: false,
            bridge_machines: false,
        };
        assert!(!encode_line(&old_hello).unwrap().contains("queue_snapshots"));

        let snapshot = ServerEvent::PromptQueueSnapshot {
            session_id: "s1".into(),
            items: vec![QueuedPromptSummary {
                message_id: "q1".into(),
                preview: "Fix the tray".into(),
                text: None,
            }],
        };
        assert_eq!(
            decode_line::<ServerEvent>(&encode_line(&snapshot).unwrap()).unwrap(),
            snapshot
        );
        assert_eq!(
            decode_line::<ServerEvent>(r#"{"event":"prompt_queue_snapshot","session_id":"s1"}"#)
                .unwrap(),
            ServerEvent::PromptQueueSnapshot {
                session_id: "s1".into(),
                items: Vec::new(),
            }
        );
        assert_eq!(
            decode_line::<ServerEvent>(r#"{"event":"from_the_future","session_id":"s1"}"#)
                .unwrap(),
            ServerEvent::Unknown
        );
    }

    #[test]
    fn queued_prompt_summary_round_trips_with_and_without_full_text() {
        let with_text = QueuedPromptSummary {
            message_id: "q1".into(),
            preview: "Fix the tray".into(),
            text: Some("Fix the tray\nwith the full prompt".into()),
        };
        assert_eq!(
            decode_line::<QueuedPromptSummary>(&encode_line(&with_text).unwrap()).unwrap(),
            with_text
        );
        let without_text = QueuedPromptSummary {
            message_id: "q2".into(),
            preview: "Old daemon".into(),
            text: None,
        };
        let encoded = encode_line(&without_text).unwrap();
        assert!(!encoded.contains("\"text\""));
        assert_eq!(
            decode_line::<QueuedPromptSummary>(&encoded).unwrap(),
            without_text
        );
        assert_eq!(
            decode_line::<QueuedPromptSummary>(
                r#"{"message_id":"q3","preview":"Older daemon"}"#
            )
            .unwrap(),
            QueuedPromptSummary {
                message_id: "q3".into(),
                preview: "Older daemon".into(),
                text: None,
            }
        );
    }

    #[test]
    fn prompt_text_matches_delivered_cross_session_previews() {
        let delivered = "[Message from Auto Ontology (uuid)]: Auto Ontology how-to... plus more\n[Multibot cross-session depth 1/4...]";
        for sent in [
            "From Auto Ontology: Auto Ontology how-to... plus...",
            "From Auto Ontology: Auto Ontology how-to... plus…",
            "> earlier question\n\nAuto Ontology how-to... plus more",
        ] {
            assert!(prompt_text_matches_delivered(sent, delivered), "{sent}");
        }
        assert!(prompt_text_matches_delivered(" hello ", "hello"));
        assert!(prompt_text_matches_delivered(
            "Ask @Ontology{1234-abcd} for citations.",
            "Ask @Ontology for citations.\n\n(Valentin wrote this to you. It also mentions @Other; do not answer for them or relay it.)",
        ));
    }

    #[test]
    fn prompt_text_matches_delivered_rejects_unrelated_messages() {
        for (sent, delivered) in [
            ("first prompt", "another prompt"),
            ("hello", "hello there"),
            ("hello…", "another hello"),
            ("...", "anything"),
            ("…", "anything"),
            ("From CLI: ", "[Message from CLI (uuid)]: "),
            ("Keep Case", "keep case"),
            ("Ask @One{uuid}", "Ask @Two{uuid}"),
        ] {
            assert!(!prompt_text_matches_delivered(sent, delivered), "{sent}");
        }
        let common = "A long prompt with the same introduction. ".repeat(10);
        assert!(!prompt_text_matches_delivered(
            &format!("{common}accept"),
            &format!("{common}reject"),
        ));
        assert!(!prompt_text_matches_delivered(
            &format!("{common}accept..."),
            &format!("{common}reject"),
        ));
    }

    #[test]
    fn prompt_text_matches_delivered_hoisted_slash_quote_replies() {
        // MBRU-481: mkHe4.png reproduction.
        let sent = "/pstack:poteto-mode\n> The ticket is INBO-509 | All ads: pick ads and compare them side by side.\n\nshow me a wireframe for this";
        let delivered = "> The ticket is INBO-509 | All ads: pick ads and compare them side by side.\n\n/pstack:poteto-mode show me a wireframe for this";
        assert!(prompt_text_matches_delivered(sent, delivered));

        // Multi-line quote with no trailing body.
        assert!(prompt_text_matches_delivered(
            "/plan\n> line 1\n> line 2",
            "> line 1\n> line 2\n\n/plan",
        ));

        // Inline command args on line 1 plus body after the quote.
        assert!(prompt_text_matches_delivered(
            "/pstack:poteto-help why?\n> error here\n\nmore details",
            "> error here\n\n/pstack:poteto-help why? more details",
        ));

        // Trailing body on the command line normalizes the same on both sides.
        assert!(prompt_text_matches_delivered(
            "/pstack:poteto-mode show me a wireframe for this\n> quoted",
            "> quoted\n\n/pstack:poteto-mode show me a wireframe for this",
        ));
        assert!(prompt_text_matches_delivered(
            "> quoted\n\n/pstack:poteto-mode show me a wireframe for this",
            "/pstack:poteto-mode show me a wireframe for this\n> quoted",
        ));

        // Blank lines between consecutive quote lines are accepted.
        assert!(prompt_text_matches_delivered(
            "/plan\n> line 1\n\n> line 2\n\nbody",
            "> line 1\n\n> line 2\n\n/plan body",
        ));

        // File paths are not slash commands and stay untouched.
        assert!(!prompt_text_matches_delivered(
            "/tmp/foo\n> quoted\n\nbody",
            "> quoted\n\n/tmp/foo body",
        ));
    }

    #[test]
    fn prompt_text_matches_delivered_plugin_prefixed_slash_commands() {
        // MBRU-586: Claude echoes an unqualified skill command with its plugin prefix.
        for (left, right) in [
            (
                "/poteto-mode https://screencast2.com/GMgsJ.png some text",
                "/pstack:poteto-mode https://screencast2.com/GMgsJ.png some text",
            ),
            ("/poteto-mode", "/pstack:poteto-mode"),
            (
                "/poteto-mode\n> quoted\n\nbody",
                "> quoted\n\n/pstack:poteto-mode body",
            ),
        ] {
            assert!(prompt_text_matches_delivered(left, right), "{left}");
            assert!(prompt_text_matches_delivered(right, left), "{right}");
        }
        for (sent, delivered) in [
            (
                "/poteto-mode some long text…",
                "/pstack:poteto-mode some long text with more words",
            ),
            (
                "/poteto-mode some long text...",
                "/pstack:poteto-mode some long text with more words",
            ),
            ("/poteto-mode…", "/pstack:poteto-mode body"),
        ] {
            assert!(prompt_text_matches_delivered(sent, delivered), "{sent}");
        }
    }

    #[test]
    fn prompt_text_matches_delivered_rejects_other_plugin_prefixed_commands() {
        for (sent, delivered) in [
            ("/pstack:poteto-mode body", "/other:poteto-mode body"),
            ("/plan body", "/pstack:review body"),
            ("/poteto-mode body a", "/pstack:poteto-mode body b"),
            ("/poteto-mode some text", "/pstack:poteto-mode some text more"),
            ("/pot…", "/pstack:poteto-mode body"),
            ("poteto-mode body", "/pstack:poteto-mode body"),
            ("/plan body", "/a:b:plan body"),
            ("/plan body", "/:plan body"),
            (
                "/poteto-mode\n> quoted one\n\nbody",
                "> quoted two\n\n/pstack:poteto-mode body",
            ),
        ] {
            assert!(!prompt_text_matches_delivered(sent, delivered), "{sent}");
        }
    }

    #[test]
    fn prompt_text_matches_delivered_inline_quote_after_slash_command_blank_line() {
        // MBRU-486: inline snippet quote separated by a blank line after the command.
        assert!(prompt_text_matches_delivered(
            "/pstack:poteto-mode\n\n> 1. Your yes reached me...\n\nwhere does this nonsense come from",
            "> 1. Your yes reached me...\n\n/pstack:poteto-mode where does this nonsense come from",
        ));
        // Multiple blank lines between the command and the quote.
        assert!(prompt_text_matches_delivered(
            "/plan\n\n\n> quoted\n\nbody",
            "> quoted\n\n/plan body",
        ));
        // Leading whitespace before the slash command.
        assert!(prompt_text_matches_delivered(
            "  /plan\n\n> quoted\n\nbody",
            "> quoted\n\n/plan body",
        ));
        // Mismatched quoted text is still rejected.
        assert!(!prompt_text_matches_delivered(
            "/plan\n\n> quoted one\n\nbody",
            "> quoted two\n\n/plan body",
        ));
    }

    #[test]
    fn restore_collapsed_slash_quote_restores_blockquote_breaks() {
        assert_eq!(
            restore_collapsed_slash_quote("/poteto-mode > quote\n\nbody").as_ref(),
            "/poteto-mode\n\n> quote\n\nbody"
        );
        assert_eq!(
            restore_collapsed_slash_quote("/poteto-mode /correct > quote\n\nbody").as_ref(),
            "/poteto-mode /correct\n\n> quote\n\nbody"
        );
        assert_eq!(
            restore_collapsed_slash_quote("/pstack:poteto-help > line 1\n> line 2\n\nbody")
                .as_ref(),
            "/pstack:poteto-help\n\n> line 1\n> line 2\n\nbody"
        );
        assert_eq!(
            restore_collapsed_slash_quote("  /poteto-mode /correct > quote\r\n> line 2\r\n\r\nbody")
                .as_ref(),
            "/poteto-mode /correct\n\n> quote\r\n> line 2\r\n\r\nbody"
        );
        assert_eq!(
            restore_collapsed_slash_quote("/poteto-mode >").as_ref(),
            "/poteto-mode\n\n>"
        );
        assert_eq!(
            restore_collapsed_slash_quote("/poteto-mode >\tbody").as_ref(),
            "/poteto-mode\n\n>\tbody"
        );

        // Already valid multiline text stays untouched without extra blank lines.
        let already = "/poteto-mode /correct\n\n> quote\n\nbody";
        assert!(matches!(
            restore_collapsed_slash_quote(already),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(restore_collapsed_slash_quote(already).as_ref(), already);

        for input in [
            "/tmp/foo > bar",
            "/poteto-mode /tmp/foo > bar",
            "/poteto-mode/is/a/path > bar",
            "/poteto-mode is a > b",
            "/poteto-mode >foo",
            "> quote",
            "  > quote",
            "/poteto-mode",
        ] {
            assert!(matches!(
                restore_collapsed_slash_quote(input),
                std::borrow::Cow::Borrowed(_)
            ));
            assert_eq!(restore_collapsed_slash_quote(input).as_ref(), input);
        }
    }

    #[test]
    fn canonicalize_hoisted_slash_quote_handles_collapsed_and_hoisted_forms() {
        assert_eq!(
            canonicalize_hoisted_slash_quote("/poteto-mode /correct > quote\n\nbody").as_ref(),
            "> quote\n\n/poteto-mode /correct body"
        );
        assert_eq!(
            canonicalize_hoisted_slash_quote("/poteto-mode /correct\n\n> quote\n\nbody").as_ref(),
            "> quote\n\n/poteto-mode /correct body"
        );
        assert!(matches!(
            canonicalize_hoisted_slash_quote("/tmp/foo > bar"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn prompt_text_matches_delivered_collapsed_slash_quotes() {
        let sent = "/poteto-mode /correct\n\n> How to enforce it: Add a Vstack Stop hook blocking any reply or ticket that suggests paid minutes or higher limits, backed by a settled decision.\n\nhow would lauren tan do this?";
        let delivered = "/poteto-mode /correct > How to enforce it: Add a Vstack Stop hook blocking any reply or ticket that suggests paid minutes or higher limits, backed by a settled decision.\n\nhow would lauren tan do this?";
        assert!(prompt_text_matches_delivered(sent, delivered));
        assert!(prompt_text_matches_delivered(delivered, sent));
        assert!(prompt_text_matches_delivered(
            "/poteto-mode > quote\n\nbody",
            "/poteto-mode\n\n> quote\n\nbody"
        ));
    }

    #[test]
    fn prompt_text_matches_delivered_rejects_mismatched_hoisted_slash_quotes() {
        // Different body text.
        assert!(!prompt_text_matches_delivered(
            "/pstack:poteto-mode\n> quoted\n\nshow me a wireframe",
            "> quoted\n\n/pstack:poteto-mode delete everything",
        ));
        // Different command.
        assert!(!prompt_text_matches_delivered(
            "/plan\n> quoted\n\nbody",
            "> quoted\n\n/review body",
        ));
        // Different quoted text.
        assert!(!prompt_text_matches_delivered(
            "/plan\n> quoted one\n\nbody",
            "> quoted two\n\n/plan body",
        ));
    }

    #[test]
    fn queued_match_keys_strip_routing_but_preserve_body_case() {
        for text in [
            "[Message from AB Test Manager (uuid)]: hold  on...\n[Multibot cross-session depth 1/4; no reply.]",
            "[MESSAGE FROM CLI]: hold on…",
            "fRoM AB Test Manager: hold\non...",
            "hold on",
        ] {
            assert_eq!(normalize_queued_match_key(text), "hold on");
        }
        assert_eq!(normalize_queued_match_key("Keep Case"), "Keep Case");
        assert_eq!(
            normalize_queued_match_key(&"é".repeat(200)).chars().count(),
            200
        );
        assert_eq!(
            normalize_queued_match_key("mention [Multibot cross-session depth] inline"),
            "mention [Multibot cross-session depth] inline"
        );
    }

    #[test]
    fn queued_match_handles_truncated_sender_previews_and_timestamp_safety() {
        let message = ChatMessage {
            id: "echo".into(),
            role: MessageRole::User,
            timestamp_ms: Some(1005),
            text: format!(
                "[Message from AB Test Manager (uuid)]: {}\n[Multibot cross-session depth 1/4; no reply.]",
                "é long body ".repeat(40)
            ),
            ..Default::default()
        };
        let preview = queued_prompt_preview(&message.text);
        assert!(preview.ends_with('…'));
        assert!(queued_prompt_matches_message(
            "q-1000-1", &preview, &message, true
        ));
        assert!(queued_prompt_matches_message(
            "q-1000-1",
            &preview.replace('…', "..."),
            &message,
            true
        ));
        assert!(!queued_prompt_matches_message(
            "q-90000-1",
            &preview,
            &message,
            true
        ));
        assert!(!queued_prompt_matches_message(
            "q-1000-1", "é", &message, true
        ));
        let undated = ChatMessage {
            timestamp_ms: None,
            ..message
        };
        assert!(!queued_prompt_matches_message(
            "q-1000-1", &preview, &undated, false
        ));
        assert!(queued_prompt_matches_message(
            "q-1000-1", &preview, &undated, true
        ));
    }

    #[test]
    fn queued_prompt_preview_is_one_clean_line() {
        assert_eq!(
            queued_prompt_preview("  Fix the\n\n  queued   tray\tplease  "),
            "Fix the queued tray please"
        );
        let long = format!("{} tail", "word ".repeat(60));
        let preview = queued_prompt_preview(&long);
        assert_eq!(preview.chars().count(), QUEUED_PREVIEW_MAX_CHARS);
        assert!(preview.ends_with("word…"), "{preview}");
        assert!(!preview.contains('\n'));
        assert_eq!(queued_prompt_preview(&"é".repeat(200)).chars().count(), 160);
    }

    #[test]
    fn queued_prompt_preview_strips_cross_session_envelope() {
        let envelope = "[Message from Postbox (abc-123)]: ping\nthe   reviewer\n[Multibot cross-session depth 1/4; do not auto-reply without useful new information. Reply via `\"$MULTIBOT_BIN\" sessions send abc-123 \"<message>\"`.]";
        assert_eq!(
            queued_prompt_preview(envelope),
            "From Postbox: ping the reviewer"
        );
        assert_eq!(
            queued_prompt_preview("[Message from CLI]: hello\n[Multibot cross-session depth 1/4; do not auto-reply without useful new information.]"),
            "From CLI: hello"
        );
        assert_eq!(
            queued_prompt_preview("mention [Multibot cross-session depth] inline"),
            "mention [Multibot cross-session depth] inline"
        );
    }

    #[test]
    fn queued_prompt_preview_shows_new_room_message_not_recent_bot_replies() {
        let context = "HT Flags Lead: old flags reply\n\nHT Support: old support reply";
        for (body, expected) in [
            (
                "Check the\n  new flags",
                "Room product lead: Check the new flags",
            ),
            ("Now check support", "Room product lead: Now check support"),
        ] {
            let envelope = format!(
                "Room \"product lead\" recent messages:\n{context}\n\nNew human message:\n{body}\n\nReply to the human. Do not send messages to other agents."
            );
            assert_eq!(queued_prompt_preview(&envelope), expected);
        }
    }

    #[test]
    fn queued_prompt_preview_unwraps_room_without_context_or_footer() {
        for header in [
            "Room \"product lead\" recent messages:\n",
            "Room \"product lead\"",
        ] {
            for footer in [
                "",
                "\n\nReply to the human. Do not send messages to other agents.",
            ] {
                let envelope = format!("{header}\n\nNew human message:\nA new\n  request{footer}");
                assert_eq!(
                    queued_prompt_preview(&envelope),
                    "Room product lead: A new request"
                );
            }
        }
    }

    #[test]
    fn queued_prompt_preview_truncates_room_body_not_context() {
        let envelope = format!(
            "Room \"équipe\" recent messages:\nBot: stale reply\n\nNew human message:\n{}\n\nReply to the human. Do not send messages to other agents.",
            "é".repeat(200)
        );
        let preview = queued_prompt_preview(&envelope);
        assert!(preview.starts_with("Room équipe: é"));
        assert_eq!(preview.chars().count(), QUEUED_PREVIEW_MAX_CHARS);
        assert!(preview.ends_with('…'));
        assert!(!preview.contains("stale"));
    }

    #[test]
    fn queued_prompt_preview_shows_the_reply_under_a_quote() {
        assert_eq!(
            queued_prompt_preview("> Built **MBRU-155**\r\n>\n> - Design\n\nmy clean\n reply"),
            "my clean reply"
        );
        assert_eq!(
            queued_prompt_preview("> no separator\nreply"),
            "> no separator reply"
        );
        assert_eq!(queued_prompt_preview("> only a quote\n\n  "), "> only a quote");
    }
}

#[cfg(test)]
mod capability_tests {
    use super::*;

    #[test]
    fn local_windows_shell_survives_its_source_path_and_rejects_others() {
        for shell in LocalWindowsShell::ALL {
            assert_eq!(LocalWindowsShell::from_id(shell.id()), Some(shell));
            assert_eq!(
                LocalWindowsShell::from_source_path(&shell.source_path("term-1")),
                Some(shell)
            );
        }
        for source in ["", "tmux:term-1", "win-shell:cmd", "win-shell:bash:term-1"] {
            let shell = LocalWindowsShell::from_source_path(source);
            assert_eq!(shell, None, "{source:?}");
        }
    }

    #[test]
    fn capabilities_and_option_carry_cover_all_harness_pairs() {
        let agents = [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Antigravity,
            AgentKind::Pi,
            AgentKind::Cursor,
            AgentKind::Shell,
        ];
        for source in agents {
            let caps = source.capabilities();
            assert_eq!(
                caps.model,
                !matches!(source, AgentKind::Cursor | AgentKind::Shell)
            );
            assert_eq!(caps.effort, caps.model);
            assert_eq!(caps.max_effort, caps.effort);
            assert_eq!(caps.permission, source != AgentKind::Shell);
            for target in agents {
                for effort in [None, Some(EffortLevel::High), Some(EffortLevel::Max)] {
                    for permission in [
                        None,
                        Some(PermissionLevel::Ask),
                        Some(PermissionLevel::Auto),
                        Some(PermissionLevel::FullAccess),
                    ] {
                        let original = SessionOptions {
                            model: Some("source-model".into()),
                            effort,
                            permission,
                        };
                        let (source_options, _) = source.carry_options_to(&original);
                        let (carried, dropped) = target.carry_options_to(&source_options);
                        let caps = target.capabilities();
                        assert_eq!(
                            carried.model,
                            caps.model.then(|| source_options.model.clone()).flatten()
                        );
                        assert_eq!(
                            carried.effort,
                            if caps.effort {
                                source_options.effort
                            } else {
                                None
                            }
                        );
                        assert_eq!(
                            carried.permission,
                            if caps.permission {
                                source_options.permission
                            } else {
                                None
                            }
                        );
                        assert_eq!(
                            dropped.contains(&"Effort"),
                            !caps.effort && source_options.effort.is_some()
                        );
                        assert_eq!(
                            dropped.contains(&"Permission"),
                            !caps.permission
                                && source_options
                                    .permission
                                    .is_some_and(|p| p != PermissionLevel::FullAccess)
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod permission_tests {
    use super::*;

    fn roundtrip<T>(value: T)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let encoded = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<T>(&encoded).unwrap(), value);
    }

    #[test]
    fn permission_shapes_roundtrip_and_legacy_defaults() {
        let prompt = PermissionPrompt {
            session_id: "s".into(),
            request_id: "r".into(),
            agent: AgentKind::Claude,
            tool_name: "Bash".into(),
            summary: "gh pr merge 42 --squash".into(),
            detail: Some("target".into()),
            reason: Some("Needs confirmation".into()),
            can_allow_for_session: true,
            created_at_ms: 123,
        };
        roundtrip(prompt.clone());
        roundtrip(ServerEvent::PermissionRequest {
            prompt: prompt.clone(),
        });
        roundtrip(ServerEvent::PermissionResolved {
            session_id: "s".into(),
            request_id: "r".into(),
        });
        for decision in [
            PermissionDecision::AllowOnce,
            PermissionDecision::AllowForSession,
            PermissionDecision::Deny { message: None },
            PermissionDecision::Deny {
                message: Some("Not that branch".into()),
            },
        ] {
            roundtrip(decision.clone());
            roundtrip(ClientRequest::RespondPermission {
                session_id: "s".into(),
                request_id: "r".into(),
                decision,
            });
        }
        assert_eq!(
            serde_json::to_value(PermissionDecision::AllowOnce).unwrap(),
            serde_json::json!({"behavior":"allow_once"})
        );
        let mut minimal = serde_json::to_value(prompt).unwrap();
        for key in ["detail", "reason", "can_allow_for_session"] {
            minimal.as_object_mut().unwrap().remove(key);
        }
        let minimal: PermissionPrompt = serde_json::from_value(minimal).unwrap();
        assert!(!minimal.can_allow_for_session);
        assert!(minimal.detail.is_none());
        let mut legacy = serde_json::to_value(SessionSummary::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("waiting_for_permission");
        assert!(
            !serde_json::from_value::<SessionSummary>(legacy)
                .unwrap()
                .waiting_for_permission
        );
    }
}

#[cfg(test)]
mod room_protocol_tests {
    use super::*;

    #[test]
    fn additive_room_requests_and_events_roundtrip() {
        let room = RoomSummary {
            id: "room-1".into(),
            name: "Planning".into(),
            members: vec![RoomMember {
                session_id: "session".into(),
                alias: "bot".into(),
                display_name: "Bot".into(),
                agent: AgentKind::Cursor,
            }],
            updated_at_ms: 42,
            last_preview: None,
            message_count: 0,
        };
        let message = RoomMessage {
            id: "message".into(),
            room_id: room.id.clone(),
            seq: 1,
            sender_kind: RoomSenderKind::Human,
            sender_session_id: None,
            sender_name: "You".into(),
            sender_agent: None,
            text: "Hello @bot".into(),
            targets: vec!["session".into()],
            timestamp_ms: 42,
        };
        for request in [
            ClientRequest::ListRooms,
            ClientRequest::CreateRoom {
                name: room.name.clone(),
                member_session_ids: vec!["session".into()],
            },
            ClientRequest::UpdateRoomMembers {
                room_id: room.id.clone(),
                name: None,
                member_session_ids: Vec::new(),
            },
            ClientRequest::DeleteRoom {
                room_id: room.id.clone(),
            },
            ClientRequest::GetRoomHistory {
                room_id: room.id.clone(),
                limit: None,
            },
            ClientRequest::SendRoomMessage {
                room_id: room.id.clone(),
                text: message.text.clone(),
            },
        ] {
            assert_eq!(
                decode_line::<ClientRequest>(&encode_line(&request).unwrap()).unwrap(),
                request
            );
        }
        for event in [
            ServerEvent::Rooms {
                rooms: vec![room.clone()],
            },
            ServerEvent::RoomCreated { room: room.clone() },
            ServerEvent::RoomUpdated { room: room.clone() },
            ServerEvent::RoomDeleted {
                room_id: room.id.clone(),
            },
            ServerEvent::RoomHistory {
                room_id: room.id.clone(),
                messages: vec![message.clone()],
            },
            ServerEvent::RoomMessageAppend {
                room_id: room.id.clone(),
                message,
            },
        ] {
            assert_eq!(
                decode_line::<ServerEvent>(&encode_line(&event).unwrap()).unwrap(),
                event
            );
        }
        assert_eq!(
            encode_line(&ClientRequest::ListRooms).unwrap(),
            "{\"op\":\"list_rooms\"}\n"
        );
        assert_eq!(
            decode_line::<ClientRequest>(r#"{"op":"get_room_history","room_id":"room"}"#).unwrap(),
            ClientRequest::GetRoomHistory {
                room_id: "room".into(),
                limit: None
            }
        );
        assert_eq!(PROTOCOL_VERSION, 1);
    }
}
