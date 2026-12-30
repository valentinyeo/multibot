//! Turn errors `agy` never wrote into its own transcript.
//!
//! A chat with a native transcript shows that file, and only the CLI writes to it. A turn that
//! failed without a reply leaves nothing there, so the daemon keeps the error beside the hosted
//! histories. History pages and session summaries put it back by time.

use super::*;
use crate::providers::{HistoryPage, read_history_page};
use std::io::{BufRead, BufReader};

/// Keeps the record out of session discovery, which lists every other `.jsonl` beside it.
const SIDECAR_SUFFIX: &str = ".notices.jsonl";
/// Transcript read before a page to see whether a notice belongs to an older one.
const LOOKBACK_BYTES: usize = 64 * 1024;

fn notices_path(home: &Path, conversation_id: &str) -> PathBuf {
    let digest = sha256_hex(format!("antigravity-notices:{conversation_id}").as_bytes());
    home.join(".multibot")
        .join("history")
        .join(format!("{}{SIDECAR_SUFFIX}", &digest[..32]))
}

pub(super) fn is_notices_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(SIDECAR_SUFFIX))
}

/// Records `notice` as part of the chat that shows the native `transcript`.
#[cold]
#[inline(never)]
pub fn append_turn_notice(home: &Path, transcript: &Path, notice: &ChatMessage) -> Result<()> {
    let conversation = brain_conversation_id(transcript)
        .ok_or_else(|| anyhow::anyhow!("{} names no conversation", transcript.display()))?;
    append_history_record(
        &notices_path(home, &conversation),
        &serde_json::to_value(notice)?,
    )
}

/// Recorded notices for the chat that shows `transcript`, oldest first.
fn read_notices(home: &Path, transcript: &Path) -> Vec<ChatMessage> {
    let Some(conversation) = brain_conversation_id(transcript) else {
        return Vec::new();
    };
    let Ok(file) = fs::File::open(notices_path(home, &conversation)) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(std::io::Result::ok)
        .filter_map(|line| serde_json::from_str::<ChatMessage>(&line).ok())
        .collect()
}

fn last_row_ms(messages: &[ChatMessage]) -> Option<i64> {
    messages.iter().rev().find_map(|row| row.timestamp_ms)
}

/// Puts recorded notices back into `page`, whose offsets are still those of `transcript`.
///
/// A notice goes right above the first newer row, or to the end of the newest page, so each one
/// shows on exactly one page. The live event already carried it to open chats.
pub fn merge_turn_notices(home: &Path, transcript: &Path, page: &mut HistoryPage) {
    let notices = read_notices(home, transcript);
    if !notices.is_empty() {
        merge_recorded_notices(notices, transcript, page);
    }
}

#[cold]
#[inline(never)]
fn merge_recorded_notices(notices: Vec<ChatMessage>, transcript: &Path, page: &mut HistoryPage) {
    let newest_page = page.latest_offset >= page.file_size;
    let mut row_before_page = None;
    for notice in notices {
        let Some(ts) = notice.timestamp_ms else {
            continue;
        };
        let newer = page
            .messages
            .iter()
            .position(|row| row.timestamp_ms.is_some_and(|row_ms| row_ms > ts));
        let index = match newer {
            Some(0) if page.oldest_offset > 0 => {
                let before = *row_before_page.get_or_insert_with(|| {
                    read_history_page(
                        AgentKind::Antigravity,
                        transcript,
                        Some(page.oldest_offset),
                        Some(LOOKBACK_BYTES),
                        None,
                        None,
                    )
                    .ok()
                    .and_then(|older| last_row_ms(&older.messages))
                });
                if before.is_none_or(|row_ms| row_ms > ts) {
                    continue;
                }
                0
            }
            Some(index) => index,
            None if newest_page => page.messages.len(),
            None => continue,
        };
        page.messages.insert(index, notice);
    }
}

/// Makes a notice newer than every transcript row the chat's last reply, so the session list
/// previews it and marks the chat unread.
pub fn overlay_latest_notice(transcript: &Path, tail: &mut ParsedSlice) {
    let Some(home) = transcript
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == ".gemini"))
        .and_then(Path::parent)
    else {
        return;
    };
    let Some(notice) = read_notices(home, transcript).pop() else {
        return;
    };
    if notice.timestamp_ms <= last_row_ms(&tail.messages) {
        return;
    }
    tail.messages.push(notice);
    tail.tail_activity = TailActivity::Idle;
    populate_last_assistant_fields(tail);
}
