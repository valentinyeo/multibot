//! Mirrors a Multibot session rename into the native storage of each harness, so the
//! chat reads the same name in Claude Code, Pi, Codex and Antigravity.
//!
//! Every write here is best-effort: a missing native directory, an unreadable transcript
//! or a foreign schema never fails the rename the user asked for. Multibot's own metadata
//! stays authoritative, and the native mirror only fills in when no override exists.

use super::*;
use crate::providers::antigravity::is_conversation_id;
use crate::providers::{with_file_lock, write_text_atomic};
use anyhow::{Context, Result};
use std::fs;

/// True for ids Multibot accepts as a file name under `self.home`.
///
/// Anything else (a `/`, `..`, a NUL) is refused before a path is built, so a hostile
/// `session_id` can never escape the Multibot or harness directories.
pub(super) fn is_safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A Claude, Pi or Codex transcript we are willing to append to: a real file, `jsonl`,
/// and inside the Multibot home.
pub(super) fn transcript_under(path: &Path, roots: &[PathBuf]) -> bool {
    if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return false;
    }
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return false;
    };
    roots.iter().any(|root| {
        std::fs::canonicalize(root)
            .map(|root| canonical.starts_with(root))
            .unwrap_or(false)
    })
}

/// Escapes a title for protobuf text format (`\` and `"`), dropping control characters.
pub(super) fn escape_pbtxt_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

/// Replaces (or prepends) the `title:"..."` token in an Antigravity `.pbtxt` annotation
/// body while keeping every other field, such as `plan_execute:true`.
///
/// The value may itself contain escaped quotes, so the scan skips over `\"` pairs instead
/// of stopping at the first quote it sees.
pub(super) fn upsert_pbtxt_title(existing: &str, title: &str) -> String {
    let token = format!("title:\"{}\"", escape_pbtxt_string(title));
    let Some(start) = existing.find("title:") else {
        let rest = existing.trim_start();
        return if rest.is_empty() {
            format!("{token}\n")
        } else {
            format!("{token} {rest}")
        };
    };
    let value_start = start + "title:".len();
    let after = &existing[value_start..];
    let value_end = if let Some(quoted) = after.strip_prefix('"') {
        let mut escaped = false;
        let mut close = None;
        for (offset, ch) in quoted.char_indices() {
            match (escaped, ch) {
                (false, '\\') => escaped = true,
                (false, '"') => {
                    close = Some(offset);
                    break;
                }
                _ => escaped = false,
            }
        }
        close.map(|offset| value_start + 1 + offset + 1)
    } else {
        after
            .find(char::is_whitespace)
            .map(|offset| value_start + offset)
    };
    let Some(value_end) = value_end else {
        return existing.to_string();
    };
    let mut out = String::with_capacity(existing.len() + title.len());
    out.push_str(&existing[..start]);
    out.push_str(&token);
    out.push_str(&existing[value_end..]);
    out
}

/// The harness-native conversation id Antigravity annotates a rename under.
pub(super) fn antigravity_conversation_id(
    home: &Path,
    source_path: &str,
    session_id: &str,
    native_session_id: Option<&str>,
) -> Option<String> {
    let resolved = native_session_id
        .filter(|id| is_conversation_id(id))
        .map(str::to_string)
        .or_else(|| crate::providers::antigravity::brain_conversation_id(Path::new(source_path)))
        .or_else(|| {
            (home.join(".gemini/antigravity-cli").is_dir()
                && is_conversation_id(session_id)
                && is_safe_session_id(session_id))
            .then(|| session_id.to_string())
        });
    resolved.filter(|id| is_safe_session_id(id))
}

impl ProcessManager {
    /// Mirrors `clean_title` into the harness that owns this session. Always best-effort.
    pub(super) fn sync_harness_rename(
        &self,
        session_id: &str,
        agent: AgentKind,
        source_path: &str,
        clean_title: &str,
        native_session_id: Option<&str>,
    ) {
        if !is_safe_session_id(session_id) {
            eprintln!("multibotd: refusing to mirror a rename for an unsafe session id");
            return;
        }
        let result = match agent {
            AgentKind::Shell | AgentKind::Cursor => Ok(()),
            AgentKind::Claude => self.sync_claude_rename(session_id, source_path, clean_title),
            AgentKind::Pi => self.sync_pi_rename(session_id, source_path, clean_title),
            AgentKind::Codex => {
                self.sync_codex_rename(session_id, source_path, clean_title, native_session_id)
            }
            AgentKind::Antigravity => self.sync_antigravity_rename(
                session_id,
                source_path,
                clean_title,
                native_session_id,
            ),
        };
        if let Err(err) = result {
            eprintln!("multibotd: harness rename mirror skipped: {err:#}");
        }
    }

    fn session_transcript(&self, session_id: &str, agent: AgentKind, source_path: &str) -> PathBuf {
        if !source_path.trim().is_empty() {
            return PathBuf::from(source_path);
        }
        self.resolve_session_source_path(session_id, agent, None)
    }

    /// Claude records `/rename` as a `custom-title` row; the provider already reads it.
    fn sync_claude_rename(&self, session_id: &str, source_path: &str, title: &str) -> Result<()> {
        let path = self.session_transcript(session_id, AgentKind::Claude, source_path);
        let roots = [self.home.join(".claude"), self.home.join(".multibot")];
        if !transcript_under(&path, &roots) {
            return Ok(());
        }
        append_history_record(
            &path,
            &json!({"type": "custom-title", "customTitle": title, "sessionId": session_id}),
        )
    }

    /// Pi records `/name` as a `session_info` row with a fresh entry id.
    fn sync_pi_rename(&self, session_id: &str, source_path: &str, title: &str) -> Result<()> {
        let path = self.session_transcript(session_id, AgentKind::Pi, source_path);
        let roots = [self.home.join(".pi"), self.home.join(".multibot")];
        if !transcript_under(&path, &roots) {
            return Ok(());
        }
        let entry_id = format!("{:08x}", self.next_seq() as u32);
        append_history_record(
            &path,
            &json!({
                "type": "session_info",
                "id": entry_id,
                "parentId": null,
                "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "name": title,
            }),
        )
    }

    /// Codex records `/rename` in `~/.codex/session_index.jsonl`, keyed by thread id.
    fn sync_codex_rename(
        &self,
        session_id: &str,
        source_path: &str,
        title: &str,
        native_session_id: Option<&str>,
    ) -> Result<()> {
        let thread_id = native_session_id
            .filter(|id| is_safe_session_id(id))
            .unwrap_or(session_id);
        let index_path = self.home.join(".codex/session_index.jsonl");
        let transcript = self.session_transcript(session_id, AgentKind::Codex, source_path);
        let codex_dir = self.home.join(".codex");
        if !codex_dir.is_dir() && !transcript.is_file() {
            return Ok(());
        }
        append_history_record(
            &index_path,
            &json!({
                "id": thread_id,
                "thread_name": title,
                "updated_at": chrono::Utc::now().to_rfc3339(),
            }),
        )
    }

    /// Antigravity keeps a chat title in `~/.gemini/antigravity-cli/annotations/<id>.pbtxt`.
    fn sync_antigravity_rename(
        &self,
        session_id: &str,
        source_path: &str,
        title: &str,
        native_session_id: Option<&str>,
    ) -> Result<()> {
        // A Multibot-mirrored transcript carries its own `multibot_meta` title.
        let mirror_root = self.home.join(".multibot/antigravity");
        if Path::new(source_path).is_file() && Path::new(source_path).starts_with(&mirror_root) {
            append_history_record(
                Path::new(source_path),
                &json!({"type": "multibot_meta", "session_id": session_id, "title": title}),
            )
            .with_context(|| "append mirrored antigravity title")?;
        }
        let Some(conv_id) =
            antigravity_conversation_id(&self.home, source_path, session_id, native_session_id)
        else {
            return Ok(());
        };
        let cli_dir = self.home.join(".gemini/antigravity-cli");
        let annotation = cli_dir.join("annotations").join(format!("{conv_id}.pbtxt"));
        // Never invent an Antigravity install that is not there.
        if !annotation.exists() && !cli_dir.is_dir() {
            return Ok(());
        }
        with_file_lock(&annotation, || {
            let existing = fs::read_to_string(&annotation).unwrap_or_default();
            write_text_atomic(&annotation, &upsert_pbtxt_title(&existing, title))
        })
    }
}

#[cfg(test)]
#[path = "harness_rename_tests.rs"]
mod tests;
