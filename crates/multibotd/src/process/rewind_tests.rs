use super::*;
use crate::providers::{AntigravityProvider, ClaudeProvider};
use serde_json::{Value, json};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

const AGY_CONV: &str = "aaaabbbb-0000-1111-2222-333344445555";
#[cfg(unix)]
const AGY_FORK: &str = "ccccdddd-0000-1111-2222-333344445555";
const CODEX_THREAD: &str = "0199aaaa-bbbb-cccc-dddd-eeeeffff0000";

fn temp_home(tag: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "multibotd-rewind-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn lines(rows: &[Value]) -> String {
    rows.iter().map(|row| format!("{row}\n")).collect()
}

fn user_ids(provider: &dyn AgentProvider, bytes: &[u8]) -> Vec<String> {
    provider
        .parse_slice(bytes, 0)
        .messages
        .into_iter()
        .filter(|message| message.role == MessageRole::User)
        .map(|message| message.id)
        .collect()
}

fn assistant_id(provider: &dyn AgentProvider, bytes: &[u8]) -> String {
    provider
        .parse_slice(bytes, 0)
        .messages
        .into_iter()
        .find(|message| message.role == MessageRole::Assistant)
        .map(|message| message.id)
        .expect("fixture has an assistant reply")
}

fn drain(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> Vec<ServerEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

fn rewound(events: &[ServerEvent]) -> (&str, &str, Option<&str>, Option<&str>) {
    events
        .iter()
        .find_map(|event| match event {
            ServerEvent::SessionRewound {
                session_id,
                restored_text,
                new_session_id,
                new_source_path,
                ..
            } => Some((
                session_id.as_str(),
                restored_text.as_str(),
                new_session_id.as_deref(),
                new_source_path.as_deref(),
            )),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no SessionRewound in {events:?}"))
}

fn claude_turn(n: u32, prompt: &str, answer: &str) -> String {
    lines(&[
        json!({"type":"user","uuid":format!("u{n}"),"message":{"role":"user","content":prompt}}),
        json!({"type":"assistant","uuid":format!("a{n}"),"message":{
            "role":"assistant","content":[{"type":"text","text":answer}]
        }}),
    ])
}

#[tokio::test]
async fn claude_rewind_keeps_earlier_turns_byte_for_byte_and_restores_the_prompt() {
    let home = temp_home("claude");
    let path = home.join(".claude/projects/demo/sess-1.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let turn1 = claude_turn(1, "first prompt", "first answer");
    let rest = format!(
        "{}{}",
        claude_turn(2, "second prompt", "second answer"),
        claude_turn(3, "third prompt", "third answer")
    );
    let original = format!("{turn1}{rest}");
    fs::write(&path, &original).unwrap();
    assert_eq!(
        user_ids(&ClaudeProvider, original.as_bytes()),
        ["u1", "u2", "u3"]
    );

    let outside = temp_home("claude-outside");
    let foreign = outside.join("escape.jsonl");
    fs::write(&foreign, &original).unwrap();
    let plan = |sid: &str, agent: AgentKind, path: &Path, id: &str| {
        plan_rewind(&home, sid, agent, path, id).map_err(|err| err.to_string())
    };
    let err = plan("sess-1", AgentKind::Claude, &path, "a2").unwrap_err();
    assert!(err.contains("Only your own"), "{err}");
    let err = plan("sess-1", AgentKind::Claude, &path, "missing").unwrap_err();
    assert!(err.contains("not in this chat"), "{err}");
    let err = plan("sess-1", AgentKind::Claude, &foreign, "u2").unwrap_err();
    assert!(err.contains("outside"), "{err}");
    assert!(plan("../escape", AgentKind::Claude, &path, "u2").is_err());
    assert!(plan("sess-1", AgentKind::Claude, &path, " ").is_err());
    assert!(plan("sess-1", AgentKind::Shell, &path, "u2").is_err());
    assert!(plan("sess-1", AgentKind::Pi, &path, "u2").is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(fs::read_to_string(&foreign).unwrap(), original);

    let plan = plan_rewind(&home, "sess-1", AgentKind::Claude, &path, "u2").unwrap();
    assert_eq!(
        plan,
        RewindPlan::TruncateTranscript {
            cut: TranscriptCut {
                path: fs::canonicalize(&path).unwrap(),
                offset: turn1.len() as u64,
            },
            restored_text: "second prompt".into(),
        }
    );

    let (tx, _out) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let (reply, mut rx) = mpsc::unbounded_channel();
    let source = path.to_string_lossy().into_owned();
    mgr.rewind_session(&reply, "sess-1".into(), AgentKind::Claude, source, plan)
        .await;

    assert_eq!(fs::read_to_string(&path).unwrap(), turn1);
    let siblings: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(siblings, ["sess-1.jsonl"], "no temp file is left behind");
    let events = drain(&mut rx);
    assert_eq!(
        rewound(&events),
        ("sess-1", "second prompt", None, None)
    );
    let history = events
        .iter()
        .find_map(|event| match event {
            ServerEvent::History { messages, .. } => Some(messages),
            _ => None,
        })
        .expect("the rewound chat is re-read");
    assert!(history.iter().any(|m| m.text == "first prompt"));
    assert!(history.iter().any(|m| m.text == "first answer"));
    assert!(
        history
            .iter()
            .all(|m| !m.text.contains("second") && !m.text.contains("third"))
    );
    fs::remove_dir_all(home).unwrap();
    fs::remove_dir_all(outside).unwrap();
}

/// A native `agy` brain transcript: two turns, steps 0..=3.
fn seed_agy_transcript(home: &Path) -> (PathBuf, String, u64) {
    let path = home
        .join(".gemini/antigravity-cli/brain")
        .join(AGY_CONV)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let row = |step: u64, kind: &str, content: &str| {
        let (source, content) = if kind == "USER_INPUT" {
            (
                "USER_EXPLICIT",
                format!("<USER_REQUEST>\n{content}\n</USER_REQUEST>"),
            )
        } else {
            ("MODEL", content.to_string())
        };
        json!({
            "step_index": step,
            "source": source,
            "type": kind,
            "status": "DONE",
            "created_at": "2026-12-17T10:00:00Z",
            "content": content,
        })
    };
    let turn1 = lines(&[
        row(0, "USER_INPUT", "first prompt"),
        row(1, "PLANNER_RESPONSE", "first answer"),
    ]);
    let turn2 = lines(&[
        row(2, "USER_INPUT", "second prompt"),
        row(3, "PLANNER_RESPONSE", "second answer"),
    ]);
    let body = format!("{turn1}{turn2}");
    fs::write(&path, &body).unwrap();
    (path, body, turn1.len() as u64)
}

#[test]
fn antigravity_plan_forks_after_the_planner_step_before_the_message() {
    let home = temp_home("agy-plan");
    let (path, body, turn2_start) = seed_agy_transcript(&home);
    let ids = user_ids(&AntigravityProvider, body.as_bytes());
    assert_eq!(ids, ["agy-native-0".to_string(), format!("agy-native-{turn2_start}")]);

    let plan = plan_rewind(&home, AGY_CONV, AgentKind::Antigravity, &path, &ids[1]).unwrap();
    let RewindPlan::AntigravityFork {
        conversation_id,
        fork_after_step_index,
        transcript,
        restored_text,
        cwd,
    } = plan.clone()
    else {
        panic!("a native conversation is forked, not cut: {plan:?}");
    };
    assert_eq!(conversation_id, AGY_CONV);
    assert_eq!(fork_after_step_index, Some(1));
    assert_eq!(transcript.offset, turn2_start);
    assert_eq!(transcript.path, fs::canonicalize(&path).unwrap());
    assert_eq!(restored_text, "second prompt");
    assert!(cwd.is_absolute());

    let RewindPlan::AntigravityFork {
        fork_after_step_index,
        transcript,
        restored_text,
        ..
    } = plan_rewind(&home, AGY_CONV, AgentKind::Antigravity, &path, &ids[0]).unwrap()
    else {
        panic!("the first turn is rewound into a fresh conversation");
    };
    assert_eq!(fork_after_step_index, None);
    assert_eq!(transcript.offset, 0);
    assert_eq!(restored_text, "first prompt");

    let answer = assistant_id(&AntigravityProvider, body.as_bytes());
    assert!(plan_rewind(&home, AGY_CONV, AgentKind::Antigravity, &path, &answer).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), body);
    fs::remove_dir_all(home).unwrap();
}

/// A fake `agy acp` that logs every line it reads and answers `session/fork` and
/// `session/new` with `AGY_FORK`.
#[cfg(unix)]
fn fake_agy(home: &Path) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("fake-agy");
    let log = home.join("fake-agy.log");
    let script = r#"#!/bin/sh
log='@LOG@'
printf 'ARGV %s\n' "$*" >> "$log"
while IFS= read -r line; do
  printf 'IN %s\n' "$line" >> "$log"
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/fork"'*|*'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"@FORK@"}}\n' "$id" ;;
  esac
done
"#
    .replace("@LOG@", &log.to_string_lossy())
    .replace("@FORK@", AGY_FORK);
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

#[cfg(unix)]
fn logged_request(log: &Path, method: &str) -> Value {
    let marker = format!("\"method\":\"{method}\"");
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("IN "))
        .find(|line| line.contains(&marker))
        .map(|line| serde_json::from_str(line).unwrap())
        .unwrap_or_else(|| panic!("agy never received {method}"))
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_rewind_forks_the_conversation_over_acp() {
    let home = temp_home("agy-fork");
    let (path, body, turn2_start) = seed_agy_transcript(&home);
    let (bin, log) = fake_agy(&home);
    let ids = user_ids(&AntigravityProvider, body.as_bytes());
    let (tx, _out) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    let source = path.to_string_lossy().into_owned();
    let plan = mgr
        .prepare_rewind(AGY_CONV, AgentKind::Antigravity, &source, &ids[1])
        .await
        .unwrap();
    let (reply, mut rx) = mpsc::unbounded_channel();
    mgr.rewind_session(&reply, AGY_CONV.into(), AgentKind::Antigravity, source, plan)
        .await;

    let fork = logged_request(&log, "session/fork");
    assert_eq!(fork["jsonrpc"], "2.0");
    assert_eq!(fork["params"]["sessionId"], AGY_CONV);
    assert_eq!(
        fork["params"]["_meta"]["jetbrains"]["air"]["fork"]["messageId"],
        "step-1"
    );
    let events = drain(&mut rx);
    let (session_id, restored, new_session, new_source) = rewound(&events);
    assert_eq!(session_id, AGY_CONV);
    assert_eq!(restored, "second prompt");
    assert_eq!(new_session, None, "the chat keeps its id");
    let new_source = PathBuf::from(new_source.expect("the chat moves to the fork"));
    assert_eq!(
        new_source,
        home.join(".multibot/history").join(format!("{AGY_CONV}-r1.jsonl"))
    );
    assert!(new_source.is_file());
    assert!(events.iter().any(|event| matches!(
        event,
        ServerEvent::SessionUpdated { session } if session.id == AGY_CONV
    )));

    // The forked-from conversation is never edited; the chat freezes it before the message.
    assert_eq!(fs::read_to_string(&path).unwrap(), body);
    let handover = crate::continuity::load(&home, AGY_CONV).unwrap().unwrap();
    assert_eq!(handover.previous_segments.len(), 1);
    assert_eq!(handover.previous_segments[0].file_end, turn2_start);
    assert_eq!(handover.previous_end, turn2_start);
    assert!(handover.started);
    let meta = MetadataStore::load(&home);
    let entry = meta.get(AGY_CONV).unwrap();
    assert_eq!(entry.native_session_id.as_deref(), Some(AGY_FORK));
    assert_eq!(
        entry.source_path.as_deref(),
        Some(&*new_source.to_string_lossy())
    );
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_fork_of_the_first_turn_opens_a_new_conversation() {
    let home = temp_home("agy-new");
    let (bin, log) = fake_agy(&home);
    let forked = super::super::agy_acp::fork_conversation(&bin, &home, AGY_CONV, None)
        .await
        .unwrap();
    assert_eq!(forked, AGY_FORK);
    let opened = logged_request(&log, "session/new");
    assert_eq!(opened["params"]["cwd"], &*home.to_string_lossy());
    assert!(
        !fs::read_to_string(&log).unwrap().contains("session/fork"),
        "turn 0 has no step to fork after"
    );
    fs::remove_dir_all(home).unwrap();
}

fn codex_turn(n: u32, prompt: &str, answer: &str) -> String {
    let turn = format!("turn-{n}");
    lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":turn}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":prompt}]}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":prompt}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant",
            "content":[{"type":"output_text","text":answer}]}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":turn}}),
    ])
}

#[tokio::test]
async fn codex_rollout_is_cut_at_the_turn_when_revert_is_unavailable() {
    let home = temp_home("codex");
    let path = home
        .join(".codex/sessions/2026/12/17")
        .join(format!("rollout-2026-12-17T10-00-00-{CODEX_THREAD}.jsonl"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let kept = format!(
        "{}{}",
        lines(&[json!({"type":"session_meta","payload":{"id":CODEX_THREAD,"cwd":"/repo"}})]),
        codex_turn(1, "first prompt", "first answer")
    );
    let original = format!(
        "{kept}{}{}",
        codex_turn(2, "second prompt", "second answer"),
        codex_turn(3, "third prompt", "third answer")
    );
    fs::write(&path, &original).unwrap();
    let ids = user_ids(&CodexProvider, original.as_bytes());
    assert_eq!(ids.len(), 3, "one user message per turn: {ids:?}");

    let plan = plan_rewind(&home, CODEX_THREAD, AgentKind::Codex, &path, &ids[1]).unwrap();
    assert_eq!(
        plan,
        RewindPlan::CodexRevert {
            thread_id: Some(CODEX_THREAD.into()),
            before_turn_id: Some("turn-2".into()),
            rollout: Some(TranscriptCut {
                path: fs::canonicalize(&path).unwrap(),
                offset: kept.len() as u64,
            }),
            mirror: None,
            restored_text: "second prompt".into(),
        }
    );
    let answer = assistant_id(&CodexProvider, original.as_bytes());
    assert!(plan_rewind(&home, CODEX_THREAD, AgentKind::Codex, &path, &answer).is_err());

    let (tx, _out) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    // No `codex` binary: `thread/revert` is skipped and the rollout is cut directly.
    mgr.set_test_bin_override(Some(home.join("no-codex-here")));
    let (reply, mut rx) = mpsc::unbounded_channel();
    let source = path.to_string_lossy().into_owned();
    mgr.rewind_session(&reply, CODEX_THREAD.into(), AgentKind::Codex, source, plan)
        .await;

    assert_eq!(fs::read_to_string(&path).unwrap(), kept);
    let events = drain(&mut rx);
    assert_eq!(
        rewound(&events),
        (CODEX_THREAD, "second prompt", None, None)
    );
    let history = events
        .iter()
        .find_map(|event| match event {
            ServerEvent::History { messages, .. } => Some(messages),
            _ => None,
        })
        .expect("the rewound chat is re-read");
    assert!(history.iter().any(|m| m.text == "first prompt"));
    assert!(history.iter().all(|m| !m.text.contains("second")));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_rollout_codex_already_rewrote_is_left_alone() {
    let home = temp_home("codex-rewritten");
    let path = home.join("rollout.jsonl");
    fs::write(&path, "keep\ndrop\n").unwrap();
    let cut = TranscriptCut {
        path: path.clone(),
        offset: 5,
    };
    let digest = prefix_digest(&path, 5).unwrap();
    fs::write(&path, "kEEp\ndrop\n").unwrap();
    truncate_unless_rewritten(&cut, &digest).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "kEEp\ndrop\n");
    fs::write(&path, "keep\ndrop\n").unwrap();
    truncate_unless_rewritten(&cut, &digest).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "keep\n");
    fs::remove_dir_all(home).unwrap();
}
