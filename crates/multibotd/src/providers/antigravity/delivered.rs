//! Prompts `agy` accepted but left out of its own `transcript_full.jsonl`.
//!
//! When two prompts commit within the same second, `agy` stores and answers both, but its
//! transcript exporter skips the earlier `USER_INPUT` row. The daemon keeps its own record of
//! every accepted ACP prompt beside the hosted histories, and history reads put back the ones
//! a newer native user row overtook.

use super::*;
use crate::providers::read_history_page;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::ops::RangeInclusive;

/// Keeps the record out of session discovery, which lists every other `.jsonl` beside it.
const SIDECAR_SUFFIX: &str = ".delivered.jsonl";
/// `cap_chars` ends a cut prompt with `…`, which `prompt_text_matches_delivered` reads as a
/// prefix, so a capped record still matches its full native row.
const MAX_PROMPT_CHARS: usize = 16 * 1024;
/// How far after a send its native row, or the row that overtook it, may be stamped.
const ECHO_WINDOW_MS: i64 = 60_000;
/// Transcript read before a page or live delta to see what an earlier read already showed.
const LOOKBACK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveredPrompt {
    pub id: String,
    pub ts_ms: i64,
    pub text: String,
}

impl DeliveredPrompt {
    /// Native rows are stamped in whole seconds, so a send at `44.350` is echoed at `44`.
    fn second_ms(&self) -> i64 {
        self.ts_ms.div_euclid(1000) * 1000
    }

    fn may_be_stamped(&self, row_ms: i64) -> bool {
        (self.second_ms()..=self.second_ms() + ECHO_WINDOW_MS).contains(&row_ms)
    }

    fn is_echoed_by(&self, row: &ChatMessage) -> bool {
        row.role == MessageRole::User
            && row.timestamp_ms.is_none_or(|ts| self.may_be_stamped(ts))
            && multibot_proto::prompt_text_matches_delivered(&self.text, &row.text)
    }
}

/// Returns `<home>/.multibot/history/<sha256("antigravity-delivered:" + id)[..32]>.delivered.jsonl`.
#[cold]
#[inline(never)]
pub fn delivered_prompts_path(home: &Path, conversation_id: &str) -> PathBuf {
    let digest = sha256_hex(format!("antigravity-delivered:{conversation_id}").as_bytes());
    home.join(".multibot")
        .join("history")
        .join(format!("{}{SIDECAR_SUFFIX}", &digest[..32]))
}

pub fn is_delivered_prompts_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(SIDECAR_SUFFIX))
}

/// Records a prompt `agy` accepted, as the chat shows it.
#[cold]
#[inline(never)]
pub fn append_delivered_prompt(
    home: &Path,
    conversation_id: &str,
    id: &str,
    ts_ms: i64,
    text: &str,
) -> Result<()> {
    let text = visible_prompt_text(text);
    if text.is_empty() {
        return Ok(());
    }
    let prompt = DeliveredPrompt {
        id: id.to_string(),
        ts_ms,
        text: cap_chars(&text, MAX_PROMPT_CHARS),
    };
    append_history_record(
        &delivered_prompts_path(home, conversation_id),
        &serde_json::to_value(prompt)?,
    )
}

/// The same cleanup a native `USER_INPUT` row gets on its way to the chat, so a recorded prompt
/// and its native row compare equal.
fn visible_prompt_text(text: &str) -> String {
    let row = format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>");
    let mut message = [ChatMessage {
        text: strip_base64_in_str(&strip_system_reminders(&native_user_text(&row)))
            .trim()
            .to_string(),
        ..Default::default()
    }];
    crate::continuity::strip_context(&mut message);
    let [message] = message;
    message.text
}

/// Recorded prompts sent within `sent_ms`, oldest first.
#[cold]
#[inline(never)]
pub fn read_delivered_prompts(
    home: &Path,
    conversation_id: &str,
    sent_ms: RangeInclusive<i64>,
) -> Vec<DeliveredPrompt> {
    let path = delivered_prompts_path(home, conversation_id);
    if !path.is_file() {
        return Vec::new();
    }
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(std::io::Result::ok)
        .filter_map(|line| serde_json::from_str::<DeliveredPrompt>(&line).ok())
        .filter(|prompt| sent_ms.contains(&prompt.ts_ms))
        .collect()
}

/// Puts delivered prompts the native transcript left out back into `messages`, which were read
/// from `transcript` starting at byte `start_offset`.
///
/// A prompt counts as left out only once a newer native user row overtook it, and it goes right
/// above that row. Every row belongs to exactly one page or live delta, so a prompt is emitted
/// exactly once without remembering what was already sent.
pub fn merge_delivered_prompts(
    home: &Path,
    transcript: &Path,
    start_offset: u64,
    messages: &mut Vec<ChatMessage>,
) {
    if transcript
        .file_name()
        .is_some_and(|name| name == "transcript_full.jsonl")
        && messages.iter().any(|m| m.role == MessageRole::User)
        && let Some(conversation_id) = brain_conversation_id(transcript)
        && delivered_prompts_path(home, &conversation_id).is_file()
    {
        merge_recorded_prompts(home, &conversation_id, transcript, start_offset, messages);
    }
}

#[cold]
#[inline(never)]
fn merge_recorded_prompts(
    home: &Path,
    conversation_id: &str,
    transcript: &Path,
    start_offset: u64,
    messages: &mut Vec<ChatMessage>,
) {
    let mut earlier = Vec::new();
    let mut reaches_start = start_offset == 0;
    if !reaches_start {
        let Ok(mut page) = read_history_page(
            AgentKind::Antigravity,
            transcript,
            Some(start_offset),
            Some(LOOKBACK_BYTES),
            None,
            None,
        ) else {
            return;
        };
        crate::continuity::strip_context(&mut page.messages);
        reaches_start = page.oldest_offset == 0;
        earlier = page.messages;
    }
    let rows: Vec<&ChatMessage> = earlier.iter().chain(messages.iter()).collect();
    let stamps = || rows.iter().filter_map(|row| row.timestamp_ms);
    let (Some(first), Some(last)) = (stamps().min(), stamps().max()) else {
        return;
    };
    let prompts =
        read_delivered_prompts(home, conversation_id, first - ECHO_WINDOW_MS..=last + 999);

    // Newest first, so when one of two equal prompts is missing the later one keeps the row.
    let mut claimed: HashSet<usize> = HashSet::new();
    let mut echoes: Vec<Option<usize>> = vec![None; prompts.len()];
    for (prompt, echo) in prompts.iter().zip(&mut echoes).rev() {
        *echo = (0..rows.len())
            .rfind(|index| !claimed.contains(index) && prompt.is_echoed_by(rows[*index]));
        claimed.extend(*echo);
    }

    let mut omitted = Vec::new();
    // Prompts commit in send order, so whatever overtook one sits below every older echo.
    let mut below_echoes = 0;
    for (prompt, echo) in prompts.into_iter().zip(echoes) {
        if let Some(echo) = echo {
            below_echoes = below_echoes.max(echo + 1);
            continue;
        }
        let Some(overtaker) = (below_echoes..rows.len()).find(|&index| {
            rows[index].role == MessageRole::User
                && rows[index]
                    .timestamp_ms
                    .is_some_and(|ts| prompt.may_be_stamped(ts))
        }) else {
            continue;
        };
        // Without a row from before the send, its echo may sit above everything read here.
        let sees_send = reaches_start
            || below_echoes > 0
            || rows[..overtaker]
                .iter()
                .any(|row| row.timestamp_ms.is_some_and(|ts| ts < prompt.second_ms()));
        // An overtaker above `start_offset` belongs to an earlier page or delta.
        if sees_send && let Some(index) = overtaker.checked_sub(earlier.len()) {
            omitted.push((index, prompt));
        }
    }
    for (index, prompt) in omitted.into_iter().rev() {
        messages.insert(
            index,
            ChatMessage {
                id: prompt.id,
                role: MessageRole::User,
                text: prompt.text,
                timestamp_ms: Some(prompt.ts_ms),
                ..Default::default()
            },
        );
    }
}
