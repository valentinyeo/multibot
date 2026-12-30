use crate::voice::{VoiceSettings, VoiceTurnPace};
use anyhow::{Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use multibot_proto::VoiceTurnImage;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Read;

pub const DEEPGRAM_TTS_MODEL: &str = "aura-2-thalia-en";
pub const DEEPGRAM_TTS_SAMPLE_RATE: u32 = 24_000;
/// Speech that opens a turn while the call is listening.
pub const ONSET_SPEECH_MS: u32 = 200;
/// Speech that interrupts a reply: longer than a speaker pop, shorter than "wait".
pub const ONSET_BARGE_IN_MS: u32 = 120;
/// Speaker loudness below which playback leaves no echo worth gating.
pub const SPEAKER_REF_ACTIVE_RMS: f32 = 150.0;
/// Speaker loudness from which the echo it leaves in the microphone can be measured.
pub const SPEAKER_REF_CALIBRATE_RMS: f32 = 400.0;
pub const PRE_ROLL_SAMPLES: usize = 9600;
/// Silence that ends a spoken turn at the default `Balanced` pace: above the 700-1100 ms
/// pauses people make while thinking mid-sentence.
pub const CALL_SILENCE_END_MS: u32 = 1_200;
/// Once a turn holds this much speech, its pace's longer silence window applies.
pub const CALL_EXTENDED_SPEECH_MS: u32 = 3_000;
pub const CALL_MIN_SPEECH_MS: u32 = 240;
pub const CALL_MAX_UTTERANCE_MS: u32 = 30_000;
/// Most screenshots one voice turn carries.
pub const MAX_VOICE_TURN_IMAGES: usize = 2;
/// Largest single screenshot sent with a voice turn, before base64.
pub const MAX_VOICE_IMAGE_RAW_BYTES: usize = 2 * 1024 * 1024;
/// Largest total of all screenshots in one voice turn, before base64.
pub const MAX_VOICE_IMAGE_TOTAL_RAW_BYTES: usize = 3 * 1024 * 1024;

const SPEECH_MAX_CHARS: usize = 600;
const MAX_TTS_BYTES: u64 = 4 * 1024 * 1024;
/// Speech audio is handed to the speaker in reads of at most this many bytes (85 ms at 24 kHz).
const TTS_STREAM_CHUNK_BYTES: usize = 4096;
/// The voice model replies with only this line when the user stopped mid-thought.
const WAIT_MARKER: &str = "[[WAIT]]";
/// Trailing marks a transcript leaves where the speaker broke off.
const BREAK_OFF_MARKS: [&str; 6] = ["...", "…", ",", "—", "–", "-"];
const FILLER_WORDS: [&str; 10] = [
    "um", "uh", "uhh", "umm", "hmm", "hm", "er", "erm", "like", "well",
];
/// A sentence that stops on one of these words is almost always unfinished.
const CONTINUATION_WORDS: [&str; 30] = [
    "and", "or", "but", "so", "because", "if", "when", "while", "although", "though", "that",
    "which", "who", "where", "with", "for", "to", "of", "in", "on", "at", "about", "like", "um",
    "uh", "uhh", "umm", "well", "then", "also",
];
const TOOL_NAMES: [&str; 16] = [
    "Bash",
    "Read",
    "Write",
    "Edit",
    "MultiEdit",
    "Glob",
    "Grep",
    "LS",
    "Task",
    "WebFetch",
    "WebSearch",
    "NotebookEdit",
    "TodoWrite",
    "TodoRead",
    "BashOutput",
    "KillShell",
];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum VoiceCallPhase {
    #[default]
    Off,
    Listening,
    Thinking,
    Speaking,
}

impl VoiceCallPhase {
    pub fn start(&mut self) {
        if *self == Self::Off {
            *self = Self::Listening;
        }
    }

    pub fn start_thinking(&mut self) {
        if *self == Self::Listening {
            *self = Self::Thinking;
        }
    }

    pub fn start_speaking(&mut self) {
        if *self == Self::Thinking {
            *self = Self::Speaking;
        }
    }

    pub fn barge_in(&mut self) {
        if *self == Self::Speaking {
            *self = Self::Listening;
        }
    }

    pub fn finish_speaking(&mut self) {
        if *self == Self::Speaking {
            *self = Self::Listening;
        }
    }

    pub fn end(&mut self) {
        *self = Self::Off;
    }

    pub fn is_active(self) -> bool {
        self != Self::Off
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "",
            Self::Listening => "● Listening",
            Self::Thinking => "Thinking…",
            Self::Speaking => "Speaking…",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTurnRole {
    User,
    Agent,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceCallTurn {
    pub role: VoiceTurnRole,
    pub text: String,
    pub session_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceCallAction {
    SendToSession { session_id: String, text: String },
    SwitchSession { session_id: String },
    HandoffToMain { summary: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedVoiceReply {
    pub spoken: String,
    pub actions: Vec<VoiceCallAction>,
    /// The model judged the user is still thinking and wants the call to keep listening.
    pub wait_for_user: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSessionContext {
    pub id: String,
    pub title: String,
    pub working: bool,
    pub unread: bool,
    pub recent_messages: Vec<(String, String)>,
    /// Labels of the screenshots sent with this turn, in the order they are attached.
    pub attached_images: Vec<String>,
}

/// Prepares image bytes for a voice turn. `None` when they are empty, over
/// `MAX_VOICE_IMAGE_RAW_BYTES`, or not a PNG, JPEG, GIF, or WebP.
pub fn encode_voice_turn_image(bytes: &[u8], label: Option<String>) -> Option<VoiceTurnImage> {
    if bytes.len() > MAX_VOICE_IMAGE_RAW_BYTES {
        return None;
    }
    let media_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        return None;
    };
    Some(VoiceTurnImage {
        media_type: media_type.into(),
        data_base64: STANDARD.encode(bytes),
        label,
    })
}

fn session_status(session: &VoiceSessionContext) -> &'static str {
    match (session.working, session.unread) {
        (true, true) => "working, unread",
        (true, false) => "working",
        (false, true) => "unread",
        (false, false) => "idle",
    }
}

pub fn build_voice_agent_prompt(
    target: &VoiceSessionContext,
    other_sessions: &[VoiceSessionContext],
    call_history: &[VoiceCallTurn],
    user_utterance: &str,
) -> String {
    let mut prompt = String::new();
    prompt.push_str("You are the fast voice layer for Multibot during a live voice call.\n");
    prompt.push_str("Reply in 1-3 short plain spoken sentences.\n");
    prompt.push_str("Do not use markdown, bullet lists, file paths, or code blocks.\n");
    prompt.push_str("You have strictly read-only file and search tools (Read, Grep, Glob) in the target session's project folder.\n");
    prompt.push_str("You can also search and read web pages (WebSearch, WebFetch) for current facts or documentation, speaking only the answer without URLs or a Sources list.\n");
    prompt.push_str("Use them to inspect files, code, docs, or configs and answer questions yourself instead of handing them off.\n");
    prompt.push_str("When screenshots from the main chat are attached, look at them directly and answer questions about what they show.\n\n");
    prompt.push_str(&format!(
        "Target session: \"{}\" (id: {}) - {}.\n",
        target.title.trim(),
        target.id.trim(),
        session_status(target)
    ));
    if target.recent_messages.is_empty() {
        prompt.push_str("Recent messages in target session: none.\n\n");
    } else {
        prompt.push_str("Recent messages in target session:\n");
        for (role, text) in &target.recent_messages {
            prompt.push_str(&format!("- {}: {}\n", role.trim(), text.trim()));
        }
        prompt.push('\n');
    }
    if !target.attached_images.is_empty() {
        prompt.push_str(&format!(
            "Attached screenshots from the main chat (shown in order above): {}.\n\n",
            target.attached_images.join("; ")
        ));
    }
    if other_sessions.is_empty() {
        prompt.push_str("Other sessions: none.\n\n");
    } else {
        prompt.push_str("Other sessions the user can switch to or message:\n");
        for session in other_sessions {
            prompt.push_str(&format!(
                "- \"{}\" (id: {}) - {}\n",
                session.title.trim(),
                session.id.trim(),
                session_status(session)
            ));
        }
        prompt.push('\n');
    }
    if call_history.is_empty() {
        prompt.push_str("Call history: none.\n\n");
    } else {
        prompt.push_str("Call history:\n");
        for turn in call_history {
            let role = match turn.role {
                VoiceTurnRole::User => "User",
                VoiceTurnRole::Agent => "Agent",
                VoiceTurnRole::System => "System",
            };
            prompt.push_str(&format!("{}: {}\n", role, turn.text.trim()));
        }
        prompt.push('\n');
    }
    prompt.push_str(
        "You may append at most one structured action line after your spoken reply, only when the user asks for it:\n",
    );
    prompt.push_str("ACTION: SEND_TO_SESSION <session_id> | <message>\n");
    prompt.push_str("ACTION: SWITCH_SESSION <session_id>\n");
    prompt.push_str("ACTION: HANDOFF_TO_MAIN | <summary>\n");
    prompt.push_str("Hand work to the target session with SEND_TO_SESSION only when the user wants to edit code, run commands or builds, create commits or pull requests, or start multi-step work.\n");
    prompt.push_str("You cannot do that work yourself, so never claim you did it.\n");
    prompt.push_str("Messaging or switching to another session is fine when the user asks for it.\n");
    prompt.push_str("Do not emit an action line otherwise.\n");
    prompt.push_str(&format!(
        "If the user's transcript clearly stopped mid-sentence and they seem to be thinking, reply with only {WAIT_MARKER} so the call stays quiet and listens for the rest of their thought.\n\n"
    ));
    prompt.push_str(&format!("User: {}\nAssistant: ", user_utterance.trim()));
    prompt
}

pub fn parse_voice_agent_reply(raw: &str) -> ParsedVoiceReply {
    let mut spoken_lines = Vec::new();
    let mut actions = Vec::new();
    let mut wait_for_user = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = strip_action_prefix(trimmed) {
            if let Some(action) = parse_voice_action(rest) {
                actions.push(action);
            }
            continue;
        }
        wait_for_user |= line.contains(WAIT_MARKER);
        spoken_lines.push(line.replace(WAIT_MARKER, ""));
    }
    let spoken = prepare_for_speech(&spoken_lines.join("\n"));
    ParsedVoiceReply {
        spoken,
        actions,
        wait_for_user,
    }
}

/// One or two hesitation noises and nothing else, such as "Um..." or "uh, well".
pub fn is_pure_filler_utterance(text: &str) -> bool {
    let words = lower_words(text);
    matches!(words.len(), 1 | 2)
        && words
            .iter()
            .all(|word| FILLER_WORDS.contains(&word.as_str()))
}

/// Whether a transcript reads as if the speaker broke off mid-thought.
pub fn looks_incomplete_utterance(text: &str) -> bool {
    if is_pure_filler_utterance(text) {
        return true;
    }
    let text = text.trim();
    if text.ends_with(['?', '!']) {
        return false;
    }
    BREAK_OFF_MARKS.iter().any(|mark| text.ends_with(*mark))
        || lower_words(text)
            .last()
            .is_some_and(|word| CONTINUATION_WORDS.contains(&word.as_str()))
}

/// Joins two halves of one thought, dropping the break-off marks between them.
pub fn stitch_utterances(first: &str, second: &str) -> String {
    let mut first = first.trim();
    let second = second.trim();
    if second.is_empty() {
        return first.to_owned();
    }
    while let Some(rest) = BREAK_OFF_MARKS
        .iter()
        .find_map(|mark| first.strip_suffix(*mark))
    {
        first = rest.trim_end();
    }
    if first.is_empty() {
        return second.to_owned();
    }
    format!("{first} {second}")
}

fn strip_action_prefix(line: &str) -> Option<&str> {
    let prefix = line.get(..7)?;
    if prefix.eq_ignore_ascii_case("ACTION:") {
        Some(line[7..].trim())
    } else {
        None
    }
}

fn parse_voice_action(rest: &str) -> Option<VoiceCallAction> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let split = rest
        .find(|ch: char| ch.is_whitespace() || ch == '|')
        .unwrap_or(rest.len());
    let command = &rest[..split];
    let args = rest[split..].trim();
    if command.eq_ignore_ascii_case("SEND_TO_SESSION") {
        let (session_id, message) = args.split_once('|')?;
        let session_id = session_id.trim();
        let message = message.trim();
        if session_id.is_empty() || message.is_empty() {
            return None;
        }
        Some(VoiceCallAction::SendToSession {
            session_id: session_id.to_owned(),
            text: message.to_owned(),
        })
    } else if command.eq_ignore_ascii_case("SWITCH_SESSION") {
        let session_id = args.trim();
        if session_id.is_empty() || session_id.contains('|') {
            return None;
        }
        Some(VoiceCallAction::SwitchSession {
            session_id: session_id.to_owned(),
        })
    } else if command.eq_ignore_ascii_case("HANDOFF_TO_MAIN") {
        let summary = args.strip_prefix('|').unwrap_or(args).trim();
        if summary.is_empty() {
            return None;
        }
        Some(VoiceCallAction::HandoffToMain {
            summary: summary.to_owned(),
        })
    } else {
        None
    }
}

pub fn format_call_handoff(target_title: &str, turns: &[VoiceCallTurn]) -> Option<String> {
    let has_user = turns.iter().any(|turn| {
        turn.role == VoiceTurnRole::User && !collapse_whitespace(&turn.text).is_empty()
    });
    if !has_user {
        return None;
    }
    let mut sentences = Vec::new();
    let title = collapse_whitespace(target_title);
    if !title.is_empty() {
        sentences.push(format!("Topic: {title}"));
    }
    for turn in turns {
        let text = collapse_whitespace(&turn.text);
        if text.is_empty() {
            continue;
        }
        match turn.role {
            VoiceTurnRole::User => sentences.push(format!("User asked: {text}")),
            VoiceTurnRole::Agent => sentences.push(format!("Agent confirmed: {text}")),
            VoiceTurnRole::System => {}
        }
    }
    let mut summary = String::from("From our call: ");
    let mut first = true;
    for sentence in sentences {
        if !first {
            if !(summary.ends_with('.') || summary.ends_with('!') || summary.ends_with('?')) {
                summary.push('.');
            }
            summary.push(' ');
        }
        summary.push_str(&sentence);
        first = false;
    }
    Some(summary)
}

pub fn prepare_for_speech(raw: &str) -> String {
    let without_fences = strip_code_fences(raw);
    let mut lines = Vec::new();
    for line in without_fences.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || is_tool_call_line(trimmed) {
            continue;
        }
        let head = trim_markdown_prefix(trimmed);
        let plain_heading = head.replace("**", "").replace("__", "");
        if !lines.is_empty()
            && (plain_heading.trim().eq_ignore_ascii_case("sources:")
                || plain_heading.trim().eq_ignore_ascii_case("sources"))
        {
            break;
        }
        let mut cleaned = strip_markdown_links(head);
        cleaned = strip_raw_urls(&cleaned);
        cleaned = cleaned
            .replace("**", "")
            .replace("__", "")
            .replace(['*', '`'], "");
        if !cleaned.trim().is_empty() {
            lines.push(cleaned);
        }
    }
    let joined = lines.join(" ");
    let collapsed = collapse_whitespace(&joined);
    cap_spoken_length(collapsed, SPEECH_MAX_CHARS)
}

fn strip_code_fences(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_fence = false;
    for line in raw.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(&strip_inline_triple_backticks(line));
            out.push('\n');
        }
    }
    out
}

fn strip_inline_triple_backticks(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        result.push_str(&rest[..start]);
        let after = &rest[start + 3..];
        if let Some(end) = after.find("```") {
            rest = &after[end + 3..];
        } else {
            rest = "";
            break;
        }
    }
    result.push_str(rest);
    result
}

fn is_tool_call_line(line: &str) -> bool {
    let Some(paren) = line.find('(') else {
        return false;
    };
    let name = line[..paren].trim();
    if name.is_empty() {
        return false;
    }
    let known = TOOL_NAMES
        .iter()
        .any(|tool| name.eq_ignore_ascii_case(tool));
    known && line[paren..].contains(')')
}

fn trim_markdown_prefix(line: &str) -> &str {
    let line = line.trim_start();
    let line = if line.starts_with('#') {
        line.trim_start_matches('#').trim_start()
    } else {
        line
    };
    let line = line.trim_start();
    for marker in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return rest.trim_start();
        }
    }
    let bytes = line.as_bytes();
    let mut digits = 0;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0
        && digits + 1 < bytes.len()
        && matches!(bytes[digits], b'.' | b')')
        && bytes[digits + 1].is_ascii_whitespace()
    {
        return line[digits + 2..].trim_start();
    }
    line
}

fn strip_markdown_links(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some(close_rel) = rest[open + 1..].find(']') else {
            result.push_str(rest);
            return result;
        };
        let close = open + 1 + close_rel;
        let after = &rest[close + 1..];
        if let Some(after_paren) = after.strip_prefix('(')
            && let Some(end_rel) = after_paren.find(')')
        {
            let label = &rest[open + 1..close];
            result.push_str(&rest[..open]);
            if result.ends_with('!') {
                result.pop();
            }
            result.push_str(label);
            rest = &after_paren[end_rel + 1..];
            continue;
        }
        result.push_str(&rest[..close + 1]);
        rest = &rest[close + 1..];
    }
    result.push_str(rest);
    result
}

fn strip_raw_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let next = ["https://", "http://", "www."]
            .into_iter()
            .filter_map(|prefix| rest.find(prefix))
            .min();
        let Some(start) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let mut end = tail
            .char_indices()
            .find(|(_, ch)| {
                ch.is_whitespace()
                    || matches!(*ch, '"' | '\'' | ')' | ']' | '>' | '<' | ',' | ';')
            })
            .map_or(tail.len(), |(index, _)| index);
        while let Some(ch) = tail[..end].chars().next_back() {
            if matches!(ch, '.' | ',' | ';' | ':' | '!' | '?') {
                end -= ch.len_utf8();
            } else {
                break;
            }
        }
        if end == 0 {
            let skip = rest[start..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&rest[start..start + skip]);
            rest = &rest[start + skip..];
        } else {
            rest = &rest[start + end..];
        }
    }
    out
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space
            && !matches!(
                ch,
                '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'
            )
        {
            out.push(' ');
        }
        pending_space = false;
        out.push(ch);
    }
    out
}

fn cap_spoken_length(text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text;
    }
    let mut byte_end = 0usize;
    let mut last_sentence_end = None;
    let mut last_space_end = None;
    for (char_count, (byte_index, ch)) in text.char_indices().enumerate() {
        if char_count >= max_chars {
            break;
        }
        byte_end = byte_index + ch.len_utf8();
        if matches!(ch, '.' | '!' | '?') {
            last_sentence_end = Some(byte_end);
        } else if ch.is_whitespace() {
            last_space_end = Some(byte_index);
        }
    }
    if let Some(end) = last_sentence_end {
        let candidate = text[..end].trim_end();
        if !candidate.is_empty() {
            return candidate.to_owned();
        }
    }
    if let Some(end) = last_space_end {
        let candidate = text[..end].trim_end();
        if !candidate.is_empty() {
            return candidate.to_owned();
        }
    }
    text[..byte_end].trim_end().to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoiseFloor {
    pub value: f32,
}

impl Default for NoiseFloor {
    fn default() -> Self {
        Self { value: 100.0 }
    }
}

impl NoiseFloor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn step(&mut self, rms: f32) {
        let rate = if rms > self.value { 0.002 } else { 0.12 };
        self.value += (rms - self.value) * rate;
    }
}

const ECHO_CALIBRATION_FRAMES: u32 = 10;
const MAX_ECHO_GAIN: f32 = 0.85;

/// How much of the speaker's loudness comes back through the microphone: about 0 on
/// headphones, 0.2 or more with laptop speakers and a desk microphone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EchoCoupling {
    pub gain: f32,
    calibrated_frames: u32,
}

impl Default for EchoCoupling {
    fn default() -> Self {
        Self {
            gain: 0.35,
            calibrated_frames: 0,
        }
    }
}

impl EchoCoupling {
    /// Learns from one frame of playback. `mic_rms` and `speaker_rms` must be peaks over the
    /// same stretch of time, long enough to hold the delay between them: single frames would
    /// compare a pause in one with a syllable in the other.
    pub fn step(
        &mut self,
        mic_rms: f32,
        idle: f32,
        speaker_rms: f32,
        threshold: f32,
        onset_active: bool,
    ) {
        if speaker_rms < SPEAKER_REF_CALIBRATE_RMS {
            return;
        }
        let observed = ((mic_rms - idle).max(0.0) / speaker_rms).clamp(0.0, 1.5);
        if self.calibrated_frames == 0 {
            self.gain = observed.min(0.6);
            self.calibrated_frames = 1;
            return;
        }
        let calibrating = self.calibrated_frames < ECHO_CALIBRATION_FRAMES;
        if calibrating {
            self.calibrated_frames += 1;
        }
        // Louder than any echo so far is a person talking, not more echo.
        let may_rise = !onset_active && (calibrating || mic_rms < threshold);
        let rate = match (observed < self.gain, calibrating) {
            (true, true) => 0.35,
            (true, false) => 0.15,
            (false, true) if may_rise => 0.20,
            (false, false) if may_rise => 0.02,
            (false, _) => 0.0,
        };
        self.gain = (self.gain + (observed - self.gain) * rate).min(MAX_ECHO_GAIN);
    }

    pub fn expected_echo(&self, speaker_rms: f32) -> f32 {
        if speaker_rms < SPEAKER_REF_ACTIVE_RMS {
            0.0
        } else {
            self.gain * speaker_rms
        }
    }

    pub fn is_calibrated(&self) -> bool {
        self.calibrated_frames >= 5
    }
}

/// Microphone loudness that counts as the user talking. Echo raises it only while the speaker
/// is audible in the microphone, so pauses in the reply and headphones keep the idle gate.
pub fn barge_in_threshold(
    idle: f32,
    expected_echo: f32,
    speaking: bool,
    calibrated: bool,
    ms_into_reply: u32,
) -> f32 {
    let base = 500.0_f32.max(3.0 * idle);
    if !speaking || expected_echo <= 0.6 * base {
        return base;
    }
    let echo_gate = base.max(idle + 1.55 * expected_echo + 150.0);
    let startup = if !calibrated && ms_into_reply < 120 {
        1.25
    } else {
        1.0
    };
    echo_gate * startup
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OnsetDetector {
    high_ms: u32,
    gap_ms: u32,
}

impl OnsetDetector {
    pub fn is_active(&self) -> bool {
        self.high_ms > 0
    }

    pub fn step(
        &mut self,
        rms: f32,
        frame_ms: u32,
        threshold: f32,
        ms_since_key: u32,
        speaking: bool,
    ) -> bool {
        if ms_since_key < 400 {
            *self = Self::default();
            return false;
        }
        // Words dip on unvoiced consonants, so an interruption may hold short gaps.
        let (required_ms, max_gap_ms) = if speaking {
            (ONSET_BARGE_IN_MS, 40)
        } else {
            (ONSET_SPEECH_MS, 20)
        };
        if rms >= threshold {
            self.high_ms = self.high_ms.saturating_add(frame_ms);
            self.gap_ms = 0;
        } else {
            self.gap_ms = self.gap_ms.saturating_add(frame_ms);
            if self.gap_ms > max_gap_ms {
                *self = Self::default();
            }
        }
        if self.high_ms < required_ms {
            return false;
        }
        *self = Self::default();
        true
    }
}

#[derive(Clone)]
pub struct PreRoll {
    samples: [i16; PRE_ROLL_SAMPLES],
    pos: usize,
    filled: usize,
}

impl Default for PreRoll {
    fn default() -> Self {
        Self {
            samples: [0; PRE_ROLL_SAMPLES],
            pos: 0,
            filled: 0,
        }
    }
}

impl PreRoll {
    pub fn append(&mut self, samples: &[i16]) {
        for &sample in samples {
            self.samples[self.pos] = sample;
            self.pos = (self.pos + 1) % PRE_ROLL_SAMPLES;
            self.filled = (self.filled + 1).min(PRE_ROLL_SAMPLES);
        }
    }

    pub fn copy_last_ms(&self, ms: u32) -> Vec<i16> {
        let requested = (ms as usize).saturating_mul(16);
        let count = self.filled.min(requested);
        let start = (self.pos + PRE_ROLL_SAMPLES - count) % PRE_ROLL_SAMPLES;
        (0..count)
            .map(|index| self.samples[(start + index) % PRE_ROLL_SAMPLES])
            .collect()
    }

    pub fn copy_last_pcm_bytes(&self, ms: u32) -> Vec<u8> {
        let samples = self.copy_last_ms(ms);
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }
}

impl VoiceTurnPace {
    /// Silence that ends a turn already holding `speech_ms` of speech.
    pub fn silence_end_ms(self, speech_ms: u32) -> u32 {
        let (base, extended) = match self {
            Self::Snappy => (750, 1_050),
            Self::Balanced => (CALL_SILENCE_END_MS, 1_650),
            Self::Patient => (1_700, 2_300),
        };
        if speech_ms < CALL_EXTENDED_SPEECH_MS {
            base
        } else {
            extended
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct CallUtteranceTracker {
    active: bool,
    elapsed_ms: u32,
    silence_ms: u32,
    speech_ms: u32,
}

impl CallUtteranceTracker {
    pub fn open(&mut self) {
        self.active = true;
        self.elapsed_ms = 0;
        self.silence_ms = 0;
        self.speech_ms = 0;
    }

    pub fn is_open(&self) -> bool {
        self.active
    }

    pub fn step(&mut self, rms: f32, threshold: f32, frame_ms: u32) -> Option<bool> {
        self.step_with_pace(rms, threshold, frame_ms, VoiceTurnPace::Balanced)
    }

    pub fn step_with_pace(
        &mut self,
        rms: f32,
        threshold: f32,
        frame_ms: u32,
        pace: VoiceTurnPace,
    ) -> Option<bool> {
        if !self.active {
            return None;
        }
        self.elapsed_ms = self.elapsed_ms.saturating_add(frame_ms);
        if rms >= threshold {
            self.speech_ms = self.speech_ms.saturating_add(frame_ms);
            self.silence_ms = 0;
        } else {
            self.silence_ms = self.silence_ms.saturating_add(frame_ms);
        }
        if self.silence_ms < pace.silence_end_ms(self.speech_ms)
            && self.elapsed_ms < CALL_MAX_UTTERANCE_MS
        {
            return None;
        }
        self.active = false;
        Some(self.speech_ms >= CALL_MIN_SPEECH_MS)
    }
}

#[derive(Clone, Copy)]
struct WordSpan<'a> {
    text: &'a str,
    end: usize,
}

fn word_spans(text: &str) -> Vec<WordSpan<'_>> {
    let mut spans = Vec::new();
    let mut start = None;
    for (index, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(begin) = start.take() {
            spans.push(WordSpan {
                text: &text[begin..index],
                end: index,
            });
        }
    }
    if let Some(begin) = start {
        spans.push(WordSpan {
            text: &text[begin..],
            end: text.len(),
        });
    }
    spans
}

fn word_eq_ignore_case(left: &str, right: &str) -> bool {
    left.chars()
        .flat_map(char::to_lowercase)
        .eq(right.chars().flat_map(char::to_lowercase))
}

fn lower_words(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub fn transcript_echoes_spoken_text(text: &str, spoken: &str) -> bool {
    let text_words = lower_words(text);
    if text_words.len() < 3 {
        return false;
    }
    let spoken_words = lower_words(spoken);
    if spoken_words.len() < 3 {
        return false;
    }
    let spoken_grams: HashSet<(&str, &str, &str)> = spoken_words
        .windows(3)
        .map(|window| (window[0].as_str(), window[1].as_str(), window[2].as_str()))
        .collect();
    let total = text_words.len() - 2;
    let hits = text_words
        .windows(3)
        .filter(|window| {
            spoken_grams.contains(&(window[0].as_str(), window[1].as_str(), window[2].as_str()))
        })
        .count();
    hits * 5 >= total * 3
}

pub fn strip_echo_prefix(text: &str, spoken: &str) -> String {
    let text_words = word_spans(text);
    let spoken_words = word_spans(spoken);
    let mut spoken_index = 0usize;
    let mut matched = 0usize;
    let mut end = 0usize;
    for word in &text_words {
        let mut found = false;
        while spoken_index < spoken_words.len() {
            let candidate = spoken_words[spoken_index];
            spoken_index += 1;
            if word_eq_ignore_case(candidate.text, word.text) {
                found = true;
                break;
            }
            if matched != 0 {
                break;
            }
        }
        if !found {
            break;
        }
        matched += 1;
        end = word.end;
    }
    if matched >= 3 {
        text[end..]
            .trim_start_matches(|ch: char| {
                ch.is_whitespace() || matches!(ch, ',' | '.' | ':' | ';' | '!' | '?')
            })
            .to_owned()
    } else {
        text.to_owned()
    }
}

pub fn speak_url(config: &VoiceSettings) -> Result<String> {
    config.validate_deepgram_key()?;
    Ok(format!(
        "https://api.eu.deepgram.com/v1/speak?model={DEEPGRAM_TTS_MODEL}&encoding=linear16&sample_rate={DEEPGRAM_TTS_SAMPLE_RATE}&container=none&speed={}&mip_opt_out=true",
        config.speed.query_value()
    ))
}

pub fn synthesize_speech(config: &VoiceSettings, text: &str) -> Result<Vec<u8>> {
    let url = speak_url(config)?;
    synthesize_speech_at(config, text, &url)
}

pub fn synthesize_speech_at(config: &VoiceSettings, text: &str, url: &str) -> Result<Vec<u8>> {
    let mut pcm = Vec::new();
    synthesize_speech_streaming_at(config, text, url, |chunk| {
        pcm.extend_from_slice(&chunk);
        true
    })?;
    Ok(pcm)
}

/// Speaks `text` through Deepgram and hands each piece of 16-bit PCM to `on_chunk` as soon as it
/// arrives, so playback can start on the first syllable. Every chunk holds whole samples.
/// Returning `false` from `on_chunk` stops the download at once.
pub fn synthesize_speech_streaming<F>(config: &VoiceSettings, text: &str, on_chunk: F) -> Result<()>
where
    F: FnMut(Vec<u8>) -> bool,
{
    let url = speak_url(config)?;
    synthesize_speech_streaming_at(config, text, &url, on_chunk)
}

pub fn synthesize_speech_streaming_at<F>(
    config: &VoiceSettings,
    text: &str,
    url: &str,
    mut on_chunk: F,
) -> Result<()>
where
    F: FnMut(Vec<u8>) -> bool,
{
    config.validate_deepgram_key()?;
    let cleaned = prepare_for_speech(text);
    if cleaned.is_empty() {
        bail!("No speakable text to send to Deepgram.");
    }
    let payload = serde_json::json!({ "text": cleaned }).to_string();
    let mut response = crate::voice::shared_voice_http_agent()
        .post(url)
        .header("Authorization", format!("Token {}", config.api_key.trim()))
        .header("Content-Type", "application/json")
        .send(payload.as_bytes())
        .map_err(|_| {
            anyhow::anyhow!("Cannot reach Deepgram. Check your connection and try again.")
        })?;
    let status = response.status().as_u16();
    match status {
        200..=299 => {}
        401 | 403 => bail!("Deepgram rejected the API key. Check Settings → Voice."),
        429 => bail!("Deepgram is rate limited. Try speaking again shortly."),
        _ => bail!("Deepgram speech request failed (HTTP {status})."),
    }
    let mut body = response
        .body_mut()
        .with_config()
        .limit(MAX_TTS_BYTES)
        .reader();
    let mut buf = [0u8; TTS_STREAM_CHUNK_BYTES];
    // A read can end in the middle of a sample; its first byte waits for the next read.
    let mut carry: Option<u8> = None;
    let mut sent_any = false;
    loop {
        let read = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => bail!("Could not read the Deepgram speech audio."),
        };
        let mut chunk = Vec::with_capacity(read + 1);
        chunk.extend(carry.take());
        chunk.extend_from_slice(&buf[..read]);
        if !chunk.len().is_multiple_of(2) {
            carry = chunk.pop();
        }
        if chunk.is_empty() {
            continue;
        }
        sent_any = true;
        if !on_chunk(chunk) {
            return Ok(());
        }
    }
    if !sent_any {
        if carry.is_some() {
            bail!("Deepgram returned no valid speech audio.");
        }
        bail!("Deepgram returned no speech audio.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{VoiceProvider, VoiceSpeed};
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn call_phase_transitions_are_explicit_and_guarded() {
        let mut phase = VoiceCallPhase::default();
        assert_eq!(phase, VoiceCallPhase::Off);
        assert!(!phase.is_active());
        assert_eq!(phase.label(), "");
        phase.start_thinking();
        phase.start_speaking();
        phase.barge_in();
        phase.finish_speaking();
        assert_eq!(phase, VoiceCallPhase::Off);

        phase.start();
        assert_eq!(phase, VoiceCallPhase::Listening);
        assert!(phase.is_active());
        assert_eq!(phase.label(), "● Listening");

        phase.start_thinking();
        assert_eq!(phase, VoiceCallPhase::Thinking);
        assert_eq!(phase.label(), "Thinking…");
        phase.start_thinking();
        assert_eq!(phase, VoiceCallPhase::Thinking);

        phase.start_speaking();
        assert_eq!(phase, VoiceCallPhase::Speaking);
        assert_eq!(phase.label(), "Speaking…");
        phase.start();
        assert_eq!(phase, VoiceCallPhase::Speaking);

        phase.barge_in();
        assert_eq!(phase, VoiceCallPhase::Listening);
        phase.barge_in();
        assert_eq!(phase, VoiceCallPhase::Listening);

        phase.start_thinking();
        phase.start_speaking();
        phase.finish_speaking();
        assert_eq!(phase, VoiceCallPhase::Listening);

        phase.end();
        assert_eq!(phase, VoiceCallPhase::Off);
        phase.end();
        assert_eq!(phase, VoiceCallPhase::Off);
    }

    #[test]
    fn noise_floor_rises_slowly_and_falls_fast() {
        let mut floor = NoiseFloor::new();
        for _ in 0..500 {
            floor.step(200.0);
        }
        assert!(floor.value > 160.0 && floor.value < 200.0);
        floor.step(20_000.0);
        assert!(floor.value < 250.0);
        for _ in 0..30 {
            floor.step(50.0);
        }
        assert!(floor.value < 100.0);
    }

    /// Steps `echo` the way a call does and returns the threshold it leaves behind.
    fn step_echo(echo: &mut EchoCoupling, mic: f32, speaker: f32, frames: u32) -> f32 {
        let threshold = |echo: &EchoCoupling| {
            barge_in_threshold(
                100.0,
                echo.expected_echo(speaker),
                true,
                echo.is_calibrated(),
                500,
            )
        };
        for _ in 0..frames {
            let before = threshold(echo);
            echo.step(mic, 100.0, speaker, before, false);
        }
        threshold(echo)
    }

    #[test]
    fn echo_coupling_learns_headphones_and_speakers() {
        let mut headphones = EchoCoupling::default();
        assert!(!headphones.is_calibrated());
        assert_eq!(step_echo(&mut headphones, 120.0, 4000.0, 10), 500.0);
        assert!(headphones.gain < 0.01);
        assert!(headphones.is_calibrated());

        let mut speakers = EchoCoupling::default();
        step_echo(&mut speakers, 1100.0, 4000.0, 10);
        assert!((speakers.gain - 0.25).abs() < 0.01);
        // Plugging headphones in lowers the gate again within half a second.
        assert_eq!(step_echo(&mut speakers, 120.0, 4000.0, 25), 500.0);

        let mut silent = EchoCoupling::default();
        step_echo(&mut silent, 3000.0, SPEAKER_REF_CALIBRATE_RMS - 1.0, 50);
        assert_eq!(silent, EchoCoupling::default());
        assert_eq!(silent.expected_echo(SPEAKER_REF_ACTIVE_RMS - 1.0), 0.0);
    }

    #[test]
    fn echo_coupling_never_chases_a_person_talking() {
        let mut echo = EchoCoupling::default();
        let learned = step_echo(&mut echo, 1100.0, 4000.0, 20);
        assert_eq!(step_echo(&mut echo, learned + 1.0, 4000.0, 500), learned);

        let before = echo;
        for _ in 0..500 {
            echo.step(1500.0, 100.0, 4000.0, learned, true);
        }
        assert_eq!(echo, before, "a started onset freezes upward learning");

        // Speech too soft to interrupt may raise the gate, but normal speech still passes.
        assert!(step_echo(&mut echo, 1200.0, 4000.0, 500) < 2200.0);
        // One loud echo frame during calibration cannot lock the user out for good.
        let mut spiked = EchoCoupling::default();
        step_echo(&mut spiked, 30_000.0, 4000.0, 10);
        assert!(spiked.gain <= MAX_ECHO_GAIN);
        assert!(step_echo(&mut spiked, 1100.0, 4000.0, 50) < 2200.0);
    }

    #[test]
    fn barge_in_threshold_adds_echo_only_while_it_is_audible() {
        assert_eq!(barge_in_threshold(100.0, 1000.0, false, true, 500), 500.0);
        assert_eq!(barge_in_threshold(300.0, 0.0, true, true, 500), 900.0);
        assert_eq!(barge_in_threshold(100.0, 0.0, true, false, 0), 500.0);
        assert_eq!(barge_in_threshold(100.0, 299.0, true, true, 500), 500.0);

        let speakers = barge_in_threshold(100.0, 1000.0, true, true, 0);
        assert!((speakers - 1800.0).abs() < 1.0);
        let startup = barge_in_threshold(100.0, 1000.0, true, false, 100);
        assert!((startup - 2250.0).abs() < 1.0);
        assert_eq!(barge_in_threshold(100.0, 1000.0, true, false, 120), speakers);
    }

    #[test]
    fn onset_detector_waits_200ms_and_ignores_key_clicks() {
        let mut onset = OnsetDetector::default();
        assert!(!onset.step(3000.0, 20, 500.0, 100, false));
        for _ in 0..9 {
            assert!(!onset.step(3000.0, 20, 500.0, 500, false));
        }
        assert!(!onset.step(0.0, 20, 500.0, 500, false));
        assert!(onset.step(3000.0, 20, 500.0, 500, false));
        assert!(!onset.step(3000.0, 20, 500.0, 500, false));

        let mut gap = OnsetDetector::default();
        for _ in 0..9 {
            assert!(!gap.step(3000.0, 20, 500.0, 500, false));
        }
        assert!(!gap.step(0.0, 20, 500.0, 500, false));
        assert!(!gap.step(0.0, 20, 500.0, 500, false));
        assert!(!gap.step(3000.0, 20, 500.0, 500, false));
    }

    #[test]
    fn onset_detector_interrupts_in_120ms_across_consonant_dips() {
        // Returns the frame the onset fired on, feeding `true` as loud and `false` as quiet.
        let fires_at = |frames: &[bool], ms_since_key: u32| {
            let mut onset = OnsetDetector::default();
            frames.iter().position(|&loud| {
                let rms = if loud { 3000.0 } else { 0.0 };
                onset.step(rms, 20, 500.0, ms_since_key, true)
            })
        };
        assert_eq!(fires_at(&[true; 6], 500), Some(5));
        assert_eq!(fires_at(&[true; 30], 399), None, "key clicks stay suppressed");
        let (t, f) = (true, false);
        assert_eq!(fires_at(&[t, t, t, f, t, t, t], 500), Some(6));
        assert_eq!(fires_at(&[t, t, t, f, f, t, t, t], 500), Some(7));
        assert_eq!(fires_at(&[t, t, t, f, f, f, t, t, t], 500), None);
        assert_eq!(fires_at(&[t, t, t, f, f, f, f], 500), None, "a 60 ms pop");

        let mut onset = OnsetDetector::default();
        assert!(!onset.is_active());
        onset.step(3000.0, 20, 500.0, 500, true);
        assert!(onset.is_active());
    }

    #[test]
    fn preroll_wraps_and_returns_recent_pcm_bytes() {
        let mut roll = PreRoll::default();
        roll.append(&[1i16; 9600]);
        roll.append(&[2, 3]);
        let out = roll.copy_last_ms(200);
        assert_eq!(out.len(), 3200);
        assert_eq!(&out[out.len() - 4..], &[1, 1, 2, 3]);
        let bytes = roll.copy_last_pcm_bytes(1);
        assert_eq!(bytes.len(), 32);
        assert_eq!(&bytes[28..], &[2, 0, 3, 0]);

        let mut wrapped = PreRoll::default();
        wrapped.append(&[7i16; 9600]);
        wrapped.append(&[9i16; 9600]);
        let all = wrapped.copy_last_ms(600);
        assert_eq!(all.len(), 9600);
        assert!(all.iter().all(|&sample| sample == 9));

        let mut short = PreRoll::default();
        short.append(&[4i16; 100]);
        assert_eq!(short.copy_last_ms(600).len(), 100);
        assert!(short.copy_last_ms(0).is_empty());
    }

    #[test]
    fn utterance_tracker_handles_silence_min_speech_and_max_length() {
        let mut tracker = CallUtteranceTracker::default();
        assert!(!tracker.is_open());
        assert_eq!(tracker.step(2000.0, 500.0, 100), None);

        tracker.open();
        assert!(tracker.is_open());
        assert_eq!(tracker.step(2000.0, 500.0, 120), None);
        assert_eq!(tracker.step(0.0, 500.0, 1_199), None);
        assert_eq!(tracker.step(0.0, 500.0, 1), Some(false));
        assert!(!tracker.is_open());
        assert_eq!(tracker.step(2000.0, 500.0, 100), None);

        // A 1,100 ms pause mid-sentence keeps the turn open; 1,200 ms of silence ends it.
        tracker.open();
        assert_eq!(tracker.step(2000.0, 500.0, 120), None);
        assert_eq!(tracker.step(0.0, 500.0, 1_100), None);
        assert_eq!(tracker.step(2000.0, 500.0, 120), None);
        assert_eq!(tracker.step(0.0, 500.0, 1_180), None);
        assert_eq!(tracker.step(0.0, 500.0, 20), Some(true));

        tracker.open();
        assert_eq!(tracker.step(0.0, 500.0, CALL_SILENCE_END_MS), Some(false));

        tracker.open();
        assert_eq!(tracker.step(2000.0, 500.0, CALL_MAX_UTTERANCE_MS), Some(true));

        tracker.open();
        assert_eq!(tracker.step(0.0, 500.0, CALL_MAX_UTTERANCE_MS), Some(false));
    }

    #[test]
    fn each_pace_waits_longer_once_the_turn_holds_three_seconds_of_speech() {
        for (pace, base, extended) in [
            (VoiceTurnPace::Snappy, 750, 1_050),
            (VoiceTurnPace::Balanced, 1_200, 1_650),
            (VoiceTurnPace::Patient, 1_700, 2_300),
        ] {
            for (speech_ms, silence_ms) in [(2_999, base), (3_000, extended)] {
                let mut tracker = CallUtteranceTracker::default();
                tracker.open();
                assert_eq!(
                    tracker.step_with_pace(2000.0, 500.0, speech_ms, pace),
                    None
                );
                assert_eq!(
                    tracker.step_with_pace(0.0, 500.0, silence_ms - 1, pace),
                    None,
                    "{pace:?} after {speech_ms} ms of speech"
                );
                assert_eq!(
                    tracker.step_with_pace(0.0, 500.0, 1, pace),
                    Some(true),
                    "{pace:?} after {speech_ms} ms of speech"
                );
            }
        }
    }

    #[test]
    fn unfinished_and_filler_utterances_are_recognized() {
        for filler in ["um", "Um...", "UH,", "uh, well", "Hmm.", "um?"] {
            assert!(is_pure_filler_utterance(filler), "{filler}");
            assert!(looks_incomplete_utterance(filler), "{filler}");
        }
        for text in ["", "yes", "um okay", "um uh er"] {
            assert!(!is_pure_filler_utterance(text), "{text}");
        }
        for text in [
            "I was thinking we should maybe and",
            "Let's do it because.",
            "The first one,",
            "So the plan is...",
            "So the plan is…",
            "Move it to —",
            "Then we -",
        ] {
            assert!(looks_incomplete_utterance(text), "{text}");
        }
        for text in [
            "",
            "Tell Beta to run the tests",
            "What is Gamma working on?",
            "Come on!",
            "Ship it.",
        ] {
            assert!(!looks_incomplete_utterance(text), "{text}");
        }
    }

    #[test]
    fn stitching_joins_two_halves_with_one_space() {
        for (first, second, joined) in [
            ("we should maybe and", "switch to Beta", "we should maybe and switch to Beta"),
            (" So the plan is... ", " ship it ", "So the plan is ship it"),
            ("The first one, -", "not the second", "The first one not the second"),
            ("Ship it.", "Then tell Beta.", "Ship it. Then tell Beta."),
            ("...", "go", "go"),
            ("", "go", "go"),
            ("Wait...", "", "Wait..."),
        ] {
            assert_eq!(stitch_utterances(first, second), joined);
        }
    }

    #[test]
    fn wait_marker_is_never_spoken() {
        for raw in ["[[WAIT]]", "\n  [[WAIT]]  \n", "`[[WAIT]]`"] {
            let parsed = parse_voice_agent_reply(raw);
            assert!(parsed.wait_for_user, "{raw}");
            assert!(parsed.spoken.is_empty(), "{raw}");
            assert!(parsed.actions.is_empty(), "{raw}");
        }
        let mixed = parse_voice_agent_reply("Take your time.\n[[WAIT]]");
        assert!(mixed.wait_for_user);
        assert_eq!(mixed.spoken, "Take your time.");
        assert!(!parse_voice_agent_reply("Please wait.").wait_for_user);
    }

    #[test]
    fn transcript_echo_matching_uses_case_insensitive_three_word_overlap() {
        assert!(transcript_echoes_spoken_text(
            "Hello, this is THE reply.",
            "Hello this is the reply"
        ));
        assert!(!transcript_echoes_spoken_text(
            "yes stop that",
            "Hello this is the reply"
        ));
        assert!(!transcript_echoes_spoken_text("two words", "two words"));
        assert!(transcript_echoes_spoken_text(
            "MÜNCHEN IST SCHÖN",
            "münchen ist schön"
        ));
        assert!(!transcript_echoes_spoken_text(
            "MÜNCHEN IST SCHÖN",
            "ganz andere worte hier"
        ));

        let mut spoken = " ".repeat(10_000);
        spoken.push_str("words near the very end of this long reply");
        assert!(transcript_echoes_spoken_text(
            "words near the very end",
            &spoken
        ));
    }

    #[test]
    fn strip_echo_prefix_removes_leading_echoed_words_only() {
        assert_eq!(
            strip_echo_prefix("This is the reply, please wait", "This is the reply"),
            "please wait"
        );
        assert_eq!(
            strip_echo_prefix("Hello, this is THE reply.", "Hello this is the reply"),
            ""
        );
        assert_eq!(
            strip_echo_prefix("two words", "two words"),
            "two words"
        );
        assert_eq!(
            strip_echo_prefix("Something else entirely", "Nothing matches here"),
            "Something else entirely"
        );
    }

    #[test]
    fn speech_cleanup_strips_markup_code_links_urls_and_tool_lines() {
        let raw = "## Plan\n- Use `cargo test` **now**\n```rust\nfn main() {}\n```\nSee [the docs](https://example.com/docs) or https://example.com/raw.\nBash(ls -la)\nRead(src/main.rs)\nDone!";
        let spoken = prepare_for_speech(raw);
        assert!(spoken.contains("Plan"));
        assert!(spoken.contains("Use cargo test now"));
        assert!(spoken.contains("See the docs or."));
        assert!(spoken.contains("Done!"));
        assert!(!spoken.contains("```"));
        assert!(!spoken.contains("fn main"));
        assert!(!spoken.contains("Bash("));
        assert!(!spoken.contains("Read("));
        assert!(!spoken.contains("http"));
        assert!(!spoken.contains('*'));
        assert!(!spoken.contains('`'));
        assert!(!spoken.contains('#'));

        assert_eq!(prepare_for_speech("__bold__ text"), "bold text");
        assert_eq!(prepare_for_speech("Before ```code``` after"), "Before after");
        assert_eq!(
            prepare_for_speech("  Too   many\n\nspaces\there  "),
            "Too many spaces here"
        );
        assert_eq!(prepare_for_speech("1. First item\n2) Second item"), "First item Second item");
        assert_eq!(prepare_for_speech("![Diagram](https://x.test/a.png)"), "Diagram");
        assert_eq!(
            prepare_for_speech(
                "The latest release is 1.101.0.\n\nSources:\n- [Rust Blog](https://blog.rust-lang.org/)"
            ),
            "The latest release is 1.101.0."
        );
        assert_eq!(
            prepare_for_speech("Sources: check the docs."),
            "Sources: check the docs."
        );
    }

    #[test]
    fn speech_cleanup_caps_long_replies_at_a_sentence_boundary() {
        let long = "This is a sentence. ".repeat(60);
        let spoken = prepare_for_speech(&long);
        assert!(spoken.chars().count() <= SPEECH_MAX_CHARS);
        assert!(spoken.ends_with('.'));
        assert!(spoken.starts_with("This is a sentence."));

        let no_periods = "word ".repeat(200);
        let spoken = prepare_for_speech(&no_periods);
        assert!(spoken.chars().count() <= SPEECH_MAX_CHARS);
        assert!(spoken.ends_with("word"));
    }

    #[test]
    fn prompt_includes_target_context_actions_and_utterance() {
        let target = VoiceSessionContext {
            id: "sess-1".into(),
            title: "Release train".into(),
            working: true,
            unread: false,
            recent_messages: vec![("User".into(), "Ship the fix?".into())],
            attached_images: Vec::new(),
        };
        let other = VoiceSessionContext {
            id: "sess-2".into(),
            title: "Design review".into(),
            working: false,
            unread: true,
            recent_messages: Vec::new(),
            attached_images: Vec::new(),
        };
        let history = vec![VoiceCallTurn {
            role: VoiceTurnRole::User,
            text: "What is the status?".into(),
            session_title: Some("Release train".into()),
        }];
        let prompt = build_voice_agent_prompt(&target, &[other], &history, "Send an update");
        assert!(prompt.contains("1-3 short plain spoken sentences"));
        assert!(prompt.contains("Release train"));
        assert!(prompt.contains("sess-1"));
        assert!(prompt.contains("working"));
        assert!(prompt.contains("Ship the fix?"));
        assert!(prompt.contains("Design review"));
        assert!(prompt.contains("sess-2"));
        assert!(prompt.contains("unread"));
        assert!(prompt.contains("What is the status?"));
        assert!(prompt.contains("ACTION: SEND_TO_SESSION <session_id> | <message>"));
        assert!(prompt.contains("ACTION: SWITCH_SESSION <session_id>"));
        assert!(prompt.contains("ACTION: HANDOFF_TO_MAIN | <summary>"));
        assert!(prompt.contains("reply with only [[WAIT]]"));
        assert!(prompt.contains("strictly read-only file and search tools (Read, Grep, Glob)"));
        assert!(prompt.contains("search and read web pages (WebSearch, WebFetch)"));
        assert!(prompt.contains("only when the user wants to edit code, run commands or builds"));
        assert!(prompt.contains("User: Send an update"));

        let empty_prompt = build_voice_agent_prompt(
            &VoiceSessionContext {
                id: "sess-1".into(),
                title: "Solo".into(),
                working: false,
                unread: false,
                recent_messages: Vec::new(),
                attached_images: Vec::new(),
            },
            &[],
            &[],
            "Hello",
        );
        assert!(empty_prompt.contains("Recent messages in target session: none."));
        assert!(empty_prompt.contains("Other sessions: none."));
        assert!(empty_prompt.contains("Call history: none."));
    }

    #[test]
    fn prompt_lists_attached_screenshots_only_when_there_are_some() {
        const SECTION: &str = "Attached screenshots from the main chat";
        let mut target = VoiceSessionContext {
            id: "sess-1".into(),
            title: "Release train".into(),
            working: false,
            unread: false,
            recent_messages: Vec::new(),
            attached_images: Vec::new(),
        };
        let prompt = build_voice_agent_prompt(&target, &[], &[], "What is on screen?");
        assert!(prompt.contains("look at them directly"));
        assert!(!prompt.contains(SECTION));

        target.attached_images = vec!["pasted.png".into(), "login page".into()];
        let prompt = build_voice_agent_prompt(&target, &[], &[], "What is on screen?");
        assert!(prompt.contains(
            "Attached screenshots from the main chat (shown in order above): pasted.png; login page."
        ));
    }

    #[test]
    fn voice_images_are_sniffed_encoded_and_bounded() {
        let accepted: [(&[u8], &str, &str); 5] = [
            (b"\x89PNG\r\n\x1a\n", "image/png", "iVBORw0KGgo="),
            (b"\xff\xd8\xff", "image/jpeg", "/9j/"),
            (b"GIF87a", "image/gif", "R0lGODdh"),
            (b"GIF89a", "image/gif", "R0lGODlh"),
            (b"RIFF\0\0\0\0WEBP", "image/webp", "UklGRgAAAABXRUJQ"),
        ];
        for (bytes, media_type, data) in accepted {
            assert_eq!(
                encode_voice_turn_image(bytes, Some("shot".into())),
                Some(VoiceTurnImage {
                    media_type: media_type.into(),
                    data_base64: data.into(),
                    label: Some("shot".into()),
                })
            );
        }
        for bytes in [&b""[..], b"<html>", b"RIFF\0\0\0\0WAVE", b"RIFF"] {
            assert_eq!(encode_voice_turn_image(bytes, None), None);
        }
        let mut large = b"\xff\xd8\xff".to_vec();
        large.resize(MAX_VOICE_IMAGE_RAW_BYTES, 0);
        assert!(encode_voice_turn_image(&large, None).is_some());
        large.push(0);
        assert_eq!(encode_voice_turn_image(&large, None), None);
    }

    #[test]
    fn reply_parser_extracts_actions_and_ignores_malformed_lines() {
        let parsed = parse_voice_agent_reply(
            "Sure, I can do that.\naction: send_to_session sess-2 | Please check the build\nACTION: SWITCH_SESSION sess-3\nACTION: HANDOFF_TO_MAIN | Deploy is green",
        );
        assert_eq!(parsed.spoken, "Sure, I can do that.");
        assert_eq!(
            parsed.actions,
            vec![
                VoiceCallAction::SendToSession {
                    session_id: "sess-2".into(),
                    text: "Please check the build".into(),
                },
                VoiceCallAction::SwitchSession {
                    session_id: "sess-3".into(),
                },
                VoiceCallAction::HandoffToMain {
                    summary: "Deploy is green".into(),
                },
            ]
        );

        let parsed = parse_voice_agent_reply(
            "**On it.**\naction: switch_session abc\nACTION: HANDOFF_TO_MAIN|ready",
        );
        assert_eq!(parsed.spoken, "On it.");
        assert_eq!(
            parsed.actions,
            vec![
                VoiceCallAction::SwitchSession {
                    session_id: "abc".into(),
                },
                VoiceCallAction::HandoffToMain {
                    summary: "ready".into(),
                },
            ]
        );

        let parsed = parse_voice_agent_reply(
            "Hello there.\nACTION:\nACTION: NOPE\nACTION: SEND_TO_SESSION only-id\nACTION: SEND_TO_SESSION id |\nACTION: SWITCH_SESSION\nACTION: HANDOFF_TO_MAIN\nStill here.",
        );
        assert_eq!(parsed.spoken, "Hello there. Still here.");
        assert!(parsed.actions.is_empty());
    }

    #[test]
    fn handoff_formatter_requires_user_turns_and_captures_decisions() {
        let agent_only = vec![
            VoiceCallTurn {
                role: VoiceTurnRole::Agent,
                text: "Ready.".into(),
                session_title: None,
            },
            VoiceCallTurn {
                role: VoiceTurnRole::System,
                text: "Call started.".into(),
                session_title: None,
            },
        ];
        assert_eq!(format_call_handoff("Release train", &agent_only), None);

        let turns = vec![
            VoiceCallTurn {
                role: VoiceTurnRole::System,
                text: "Call started.".into(),
                session_title: None,
            },
            VoiceCallTurn {
                role: VoiceTurnRole::User,
                text: "Please check the deploy".into(),
                session_title: None,
            },
            VoiceCallTurn {
                role: VoiceTurnRole::Agent,
                text: "The deploy is green.".into(),
                session_title: None,
            },
            VoiceCallTurn {
                role: VoiceTurnRole::User,
                text: "Send it to the team".into(),
                session_title: None,
            },
        ];
        let summary = format_call_handoff("Release train", &turns).unwrap();
        assert!(summary.starts_with("From our call: "));
        assert!(summary.contains("Topic: Release train"));
        assert!(summary.contains("User asked: Please check the deploy"));
        assert!(summary.contains("Agent confirmed: The deploy is green."));
        assert!(summary.contains("User asked: Send it to the team"));
        assert!(!summary.contains("Call started."));
    }

    #[test]
    fn speak_url_uses_deepgram_key_even_when_cohere_is_selected() {
        let config = VoiceSettings {
            api_key: "test-key".into(),
            speed: VoiceSpeed::S140,
            ..Default::default()
        };
        assert_eq!(
            speak_url(&config).unwrap(),
            "https://api.eu.deepgram.com/v1/speak?model=aura-2-thalia-en&encoding=linear16&sample_rate=24000&container=none&speed=1.4&mip_opt_out=true"
        );

        let cohere = VoiceSettings {
            provider: VoiceProvider::Cohere,
            api_key: "deepgram-key".into(),
            cohere_api_key: "cohere-key".into(),
            language: "en".into(),
            speed: VoiceSpeed::S150,
            ..Default::default()
        };
        let url = speak_url(&cohere).unwrap();
        assert!(url.contains("speed=1.5"));
        assert!(url.contains("model=aura-2-thalia-en"));
        assert!(url.contains("sample_rate=24000"));
        assert!(url.contains("mip_opt_out=true"));

        let missing = VoiceSettings::default();
        assert!(speak_url(&missing).unwrap_err().to_string().contains("API key"));
        let invalid = VoiceSettings {
            api_key: "Bearer token".into(),
            ..Default::default()
        };
        assert!(speak_url(&invalid).unwrap_err().to_string().contains("Token"));
    }

    fn serve_tts_once(
        status: &'static str,
        response_body: Vec<u8>,
        expected_text: &'static str,
    ) -> (String, std::thread::JoinHandle<()>) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/speak?model=test", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut header_bytes = Vec::new();
            let mut byte = [0u8; 1];
            while !header_bytes.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                header_bytes.push(byte[0]);
            }
            let headers = String::from_utf8(header_bytes).unwrap();
            let lower = headers.to_ascii_lowercase();
            assert!(lower.starts_with("post /v1/speak?model=test "));
            assert!(lower.contains("authorization: token test-key"));
            assert!(lower.contains("content-type: application/json"));
            let length: usize = lower
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next())
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut body = vec![0u8; length];
            stream.read_exact(&mut body).unwrap();
            let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(payload["text"], expected_text);
            let mut response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_body.len()
            )
            .into_bytes();
            response.extend_from_slice(&response_body);
            stream.write_all(&response).unwrap();
        });
        (url, worker)
    }

    #[test]
    fn synthesizes_pcm_through_a_local_http_server() {
        let (url, worker) = serve_tts_once("200 OK", vec![1, 0, 2, 0, 9], "Hello there code");
        let config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        let pcm = synthesize_speech_at(&config, "**Hello** there `code`", &url).unwrap();
        assert_eq!(pcm, vec![1, 0, 2, 0]);
        worker.join().unwrap();
    }

    /// Serves one TTS response whose body arrives in `parts`. Before each part after the first,
    /// the server waits for the client to report the previous chunk, proving audio is handed
    /// over while the body is still downloading.
    fn serve_tts_in_parts(
        parts: Vec<Vec<u8>>,
        delivered: std::sync::mpsc::Receiver<()>,
    ) -> (String, std::thread::JoinHandle<Vec<bool>>) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/speak?model=test", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut header_bytes = Vec::new();
            let mut byte = [0u8; 1];
            while !header_bytes.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                header_bytes.push(byte[0]);
            }
            let lower = String::from_utf8(header_bytes).unwrap().to_ascii_lowercase();
            let length: usize = lower
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next())
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut body = vec![0u8; length];
            stream.read_exact(&mut body).unwrap();
            let total: usize = parts.iter().map(Vec::len).sum();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
            );
            let mut handed_over = Vec::new();
            let _ = stream.write_all(head.as_bytes());
            for (index, part) in parts.iter().enumerate() {
                if index > 0 {
                    let got = delivered.recv_timeout(Duration::from_secs(2)).is_ok();
                    handed_over.push(got);
                    if !got {
                        break;
                    }
                }
                let _ = stream.write_all(part);
                let _ = stream.flush();
            }
            handed_over
        });
        (url, worker)
    }

    #[test]
    fn streaming_synthesis_hands_over_whole_samples_before_the_body_ends() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (url, worker) =
            serve_tts_in_parts(vec![vec![1, 0, 2], vec![0, 3, 0], vec![4, 0, 5]], rx);
        let config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        let mut chunks = Vec::new();
        synthesize_speech_streaming_at(&config, "Hello there.", &url, |chunk| {
            chunks.push(chunk);
            let _ = tx.send(());
            true
        })
        .unwrap();
        assert_eq!(chunks, vec![vec![1, 0], vec![2, 0, 3, 0], vec![4, 0]]);
        assert!(chunks.iter().all(|chunk| chunk.len() % 2 == 0));
        assert_eq!(worker.join().unwrap(), vec![true, true]);
    }

    #[test]
    fn streaming_synthesis_stops_reading_when_the_listener_cancels() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (url, worker) = serve_tts_in_parts(vec![vec![1, 0, 2, 0], vec![3, 0, 4, 0]], rx);
        let config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        let mut calls = 0;
        // Returning `false` must end the call without reading on: had it kept reading, the
        // server would time out waiting for `tx` and cut the body short, failing the unwrap.
        synthesize_speech_streaming_at(&config, "Hello there.", &url, |chunk| {
            calls += 1;
            assert_eq!(chunk, vec![1, 0, 2, 0]);
            false
        })
        .unwrap();
        assert_eq!(calls, 1);
        drop(tx);
        assert_eq!(worker.join().unwrap(), vec![false]);
    }

    #[test]
    fn streaming_synthesis_rejects_empty_and_single_byte_audio() {
        let config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        let (url, worker) = serve_tts_once("200 OK", Vec::new(), "Hello.");
        let error = synthesize_speech_streaming_at(&config, "Hello.", &url, |_| true).unwrap_err();
        assert!(error.to_string().contains("no speech audio"), "{error}");
        worker.join().unwrap();

        let (url, worker) = serve_tts_once("200 OK", vec![7], "Hello.");
        let error = synthesize_speech_streaming_at(&config, "Hello.", &url, |_| true).unwrap_err();
        assert!(error.to_string().contains("no valid speech audio"), "{error}");
        worker.join().unwrap();
    }

    #[test]
    fn synthesis_maps_auth_and_rate_limit_errors() {
        let (url, worker) = serve_tts_once("401 Unauthorized", b"denied".to_vec(), "Hello.");
        let config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        let error = synthesize_speech_at(&config, "Hello.", &url).unwrap_err();
        assert!(error.to_string().contains("API key"));
        worker.join().unwrap();

        let (url, worker) =
            serve_tts_once("429 Too Many Requests", b"slow down".to_vec(), "Hello.");
        let error = synthesize_speech_at(&config, "Hello.", &url).unwrap_err();
        assert!(error.to_string().contains("rate limited"));
        worker.join().unwrap();
    }

    #[test]
    fn synthesis_maps_server_errors_and_empty_text() {
        let (url, worker) = serve_tts_once("500 Server Error", b"oops".to_vec(), "Hello.");
        let config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        let error = synthesize_speech_at(&config, "Hello.", &url).unwrap_err();
        assert!(error.to_string().contains("HTTP 500"));
        worker.join().unwrap();

        let error = synthesize_speech(&config, "```code```").unwrap_err();
        assert!(error.to_string().contains("speakable text"));
    }
}
