//! Live board-pulse telemetry that board-watching agent loops write on the host.
//!
//! Each session may have one small JSON file at
//! `~/.local/state/board-pulse/session-<id>.json`. The daemon reads them while it already
//! enriches the sidebar, so the desktop needs no polling of its own.
use crate::providers::MetadataStore;
use multibot_proto::{BoardPulse, SessionSummary};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A pulse file is a few hundred bytes. Anything bigger is not ours, so it is skipped.
const MAX_PULSE_BYTES: u64 = 16 * 1024;

const PREFIX: &str = "session-";
const SUFFIX: &str = ".json";

#[derive(Debug, Default, Deserialize)]
struct RawPulse {
    #[serde(default)]
    board: String,
    #[serde(default)]
    updated_at: f64,
    #[serde(default)]
    open: u32,
    #[serde(default)]
    breakdown: RawBreakdown,
    #[serde(default)]
    done: RawDone,
    #[serde(default, rename = "loop")]
    loop_state: RawLoop,
}

#[derive(Debug, Default, Deserialize)]
struct RawBreakdown {
    #[serde(default)]
    todo: u32,
    #[serde(default)]
    doing: u32,
    #[serde(default)]
    review: u32,
    #[serde(default)]
    other: u32,
}

#[derive(Debug, Default, Deserialize)]
struct RawDone {
    #[serde(default, rename = "1h")]
    h1: u32,
    #[serde(default, rename = "3h")]
    h3: u32,
    #[serde(default, rename = "12h")]
    h12: u32,
}

#[derive(Debug, Default, Deserialize)]
struct RawLoop {
    #[serde(default)]
    armed: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    every: String,
}

/// Vstack writes epoch seconds as a float; older writers used milliseconds. Keep both.
fn updated_at_ms(updated_at: f64) -> i64 {
    if updated_at <= 0.0 {
        return 0;
    }
    let ms = if updated_at > 1e12 {
        updated_at
    } else {
        updated_at * 1000.0
    };
    ms.round() as i64
}

/// A session id is only ever used to build a file name inside the pulse directory.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && !id.chars().any(char::is_control)
}

/// File names a pulse directory holds, or `None` when there is nothing to read.
fn pulse_files(dir: &Path) -> Option<HashSet<String>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut names = HashSet::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with(PREFIX) && name.ends_with(SUFFIX) {
            names.insert(name);
        }
    }
    (!names.is_empty()).then_some(names)
}

/// The pulse file for a session, preferring the chat id over its native agent id.
fn pulse_path(
    dir: &Path,
    names: &HashSet<String>,
    session_id: &str,
    metadata: &MetadataStore,
) -> Option<PathBuf> {
    if valid_id(session_id) {
        let name = format!("{PREFIX}{session_id}{SUFFIX}");
        if names.contains(&name) {
            return Some(dir.join(name));
        }
    }
    let native = metadata
        .get(session_id)?
        .native_session_id
        .as_deref()
        .filter(|native| valid_id(native))?;
    let name = format!("{PREFIX}{native}{SUFFIX}");
    names.contains(&name).then(|| dir.join(name))
}

/// Parses one pulse file. Symlinks, oversized files and broken JSON all read as absent.
fn read_pulse(path: &Path) -> Option<BoardPulse> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut raw = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_PULSE_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_PULSE_BYTES {
        return None;
    }
    let parsed: RawPulse = serde_json::from_slice(&raw).ok()?;
    Some(BoardPulse {
        board: parsed.board,
        updated_at_ms: updated_at_ms(parsed.updated_at),
        open: parsed.open,
        todo: parsed.breakdown.todo,
        doing: parsed.breakdown.doing,
        review: parsed.breakdown.review,
        other: parsed.breakdown.other,
        done_1h: parsed.done.h1,
        done_3h: parsed.done.h3,
        done_12h: parsed.done.h12,
        loop_armed: parsed.loop_state.armed,
        loop_name: parsed.loop_state.name,
        loop_every: parsed.loop_state.every,
    })
}

/// Fills `board_pulse` on every session that has a pulse file. Never blocks the hot path for
/// longer than one directory read, and does nothing at all on hosts without the directory.
#[inline(never)]
pub(crate) fn populate(home: &Path, sessions: &mut [SessionSummary], metadata: &MetadataStore) {
    let dir = home.join(".local/state/board-pulse");
    let Some(names) = pulse_files(&dir) else {
        for session in sessions.iter_mut() {
            session.board_pulse = None;
        }
        return;
    };
    for session in sessions.iter_mut() {
        session.board_pulse = pulse_path(&dir, &names, &session.id, metadata)
            .and_then(|path| read_pulse(&path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::SessionMetaEntry;
    use multibot_proto::AgentKind;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_home(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "multibotd-board-pulse-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session(id: &str) -> SessionSummary {
        SessionSummary {
            id: id.into(),
            agent: AgentKind::Claude,
            ..Default::default()
        }
    }

    fn write_pulse(home: &Path, file_id: &str, body: &str) {
        let dir = home.join(".local/state/board-pulse");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("session-{file_id}.json")), body).unwrap();
    }

    #[test]
    fn missing_directory_leaves_sessions_untouched() {
        let home = temp_home("missing");
        let mut sessions = vec![session("s1")];
        populate(&home, &mut sessions, &MetadataStore::default());
        assert_eq!(sessions[0].board_pulse, None);
    }

    #[test]
    fn empty_directory_leaves_sessions_untouched() {
        let home = temp_home("empty");
        std::fs::create_dir_all(home.join(".local/state/board-pulse")).unwrap();
        let mut sessions = vec![session("s1")];
        populate(&home, &mut sessions, &MetadataStore::default());
        assert_eq!(sessions[0].board_pulse, None);
    }

    #[test]
    fn parses_every_vstack_field() {
        let home = temp_home("parse");
        write_pulse(
            &home,
            "s1",
            r#"{"session":"s1","board":"13556","updated_at":1797082745.67,"open":2,
                "breakdown":{"todo":0,"doing":2,"review":0,"other":0},
                "done":{"1h":0,"3h":0,"12h":2},
                "loop":{"armed":true,"name":"vstack-board","every":"5m"}}"#,
        );
        let mut sessions = vec![session("s1")];
        populate(&home, &mut sessions, &MetadataStore::default());
        let pulse = sessions[0].board_pulse.clone().unwrap();
        assert_eq!(pulse.board, "13556");
        assert_eq!(pulse.updated_at_ms, 1_797_082_745_670);
        assert_eq!(pulse.open, 2);
        assert_eq!((pulse.todo, pulse.doing, pulse.review, pulse.other), (0, 2, 0, 0));
        assert_eq!(
            (pulse.done_1h, pulse.done_3h, pulse.done_12h),
            (0, 0, 2)
        );
        assert!(pulse.loop_armed);
        assert_eq!(pulse.loop_name, "vstack-board");
        assert_eq!(pulse.loop_every, "5m");
    }

    #[test]
    fn millisecond_timestamps_pass_through() {
        let home = temp_home("ms");
        write_pulse(&home, "s1", r#"{"updated_at":1797082745670,"open":1}"#);
        let mut sessions = vec![session("s1")];
        populate(&home, &mut sessions, &MetadataStore::default());
        assert_eq!(
            sessions[0].board_pulse.as_ref().unwrap().updated_at_ms,
            1_797_082_745_670
        );
    }

    #[test]
    fn corrupt_oversized_symlinked_and_traversal_inputs_are_ignored() {
        let home = temp_home("bad");
        write_pulse(&home, "corrupt", "{not json");
        write_pulse(&home, "huge", &format!("{{\"pad\":\"{}\"}}", "x".repeat(20_000)));
        write_pulse(&home, "loopoff", r#"{"open":0,"loop":{"armed":false}}"#);
        #[cfg(unix)]
        {
            let dir = home.join(".local/state/board-pulse");
            std::fs::write(dir.join("target.json"), r#"{"open":9}"#).unwrap();
            std::os::unix::fs::symlink(dir.join("target.json"), dir.join("session-linked.json"))
                .unwrap();
        }
        let mut sessions = vec![
            session("corrupt"),
            session("huge"),
            session("linked"),
            session("../escape"),
            session(""),
        ];
        populate(&home, &mut sessions, &MetadataStore::default());
        for session in &sessions {
            assert_eq!(session.board_pulse, None, "{}", session.id);
        }
        assert_eq!(
            read_pulse(&home.join(".local/state/board-pulse/session-loopoff.json")),
            Some(BoardPulse {
                loop_armed: false,
                ..Default::default()
            })
        );
    }

    #[test]
    fn native_session_id_is_the_fallback_file() {
        let home = temp_home("native");
        write_pulse(&home, "native-abc", r#"{"open":3,"loop":{"armed":true}}"#);
        let mut metadata = MetadataStore::default();
        metadata.sessions.insert(
            "chat-1".into(),
            SessionMetaEntry {
                native_session_id: Some("native-abc".into()),
                ..Default::default()
            },
        );
        let mut sessions = vec![session("chat-1")];
        populate(&home, &mut sessions, &metadata);
        let pulse = sessions[0].board_pulse.clone().unwrap();
        assert_eq!(pulse.open, 3);
        assert!(pulse.loop_armed);

        let mut plain = vec![session("chat-1")];
        populate(&home, &mut plain, &MetadataStore::default());
        assert_eq!(plain[0].board_pulse, None);
    }
}
