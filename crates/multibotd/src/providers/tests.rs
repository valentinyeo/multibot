use super::*;

pub(super) fn unique_temp_dir(tag: &str) -> PathBuf {
    let n = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "multibotd-mod-test-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn seed_claude_transcripts(dir: &Path, prefix: &str, count: usize, first_age_minutes: i64) {
    let root = dir.join(".claude").join("projects").join("-repo");
    fs::create_dir_all(&root).unwrap();
    for i in 0..count {
        let age_minutes = first_age_minutes + i as i64;
        let path = root.join(format!("{prefix}-{i}.jsonl"));
        let body = format!(
            "{{\"type\":\"user\",\"uuid\":\"u-{prefix}-{i}\",\"cwd\":\"/repo\",\"message\":{{\"content\":\"prompt {i}\"}}}}\n"
        );
        fs::write(&path, body).unwrap();
        set_age(&path, age_minutes * 60);
    }
}

/// Writes one Claude transcript with a caller-chosen session id.
fn seed_claude_transcript_named(dir: &Path, sid: &str, tag: &str, seconds_ago: i64) {
    let root = dir.join(".claude").join("projects").join("-repo");
    fs::create_dir_all(&root).unwrap();
    let path = root.join(format!("{sid}.jsonl"));
    fs::write(
        &path,
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u-{tag}\",\"cwd\":\"/repo\",\"message\":{{\"content\":\"{tag}\"}}}}\n"
        ),
    )
    .unwrap();
    set_age(&path, seconds_ago);
}

/// Backdates `path` so tests can place a transcript anywhere on the timeline.
fn set_age(path: &Path, seconds_ago: i64) {
    let when = SystemTime::now() - std::time::Duration::from_secs(seconds_ago.max(0) as u64);
    let file = OpenOptions::new().write(true).open(path).unwrap();
    let _ = file.set_times(std::fs::FileTimes::new().set_modified(when));
}

/// A legacy host record the read-only activity index can see. The pid is this test
/// process, which is alive for as long as the check runs.
fn write_live_chat(dir: &Path, sid: &str, tmux: &str, seconds_ago: i64) {
    let host = dir
        .join(".local")
        .join("state")
        .join("multiprompt")
        .join("agent-host");
    fs::create_dir_all(&host).unwrap();
    let stem = &sha256_hex(format!("claude:{sid}").as_bytes())[..32];
    let config = host.join(format!("{stem}.config.json"));
    fs::write(
        &config,
        format!(r#"{{"enabled":true,"provider":"claude","sid":"{sid}","tmux":"{tmux}"}}"#),
    )
    .unwrap();
    let state = host.join(format!("{stem}.state.json"));
    let pid = std::process::id();
    fs::write(
        &state,
        format!(r#"{{"pid":{pid},"sid":"{sid}","provider":"claude","tmux":"{tmux}"}}"#),
    )
    .unwrap();
    set_age(&config, seconds_ago);
    set_age(&state, seconds_ago);
}

fn seed_antigravity_transcript(dir: &Path, conversation: &str, tag: &str, seconds_ago: i64) {
    let path = dir
        .join(".gemini")
        .join("antigravity")
        .join("brain")
        .join(conversation)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        format!(
            "{{\"type\":\"USER_INPUT\",\"conversation_id\":\"{conversation}\",\"content\":\"{tag}\"}}\n"
        ),
    )
    .unwrap();
    set_age(&path, seconds_ago);
}

/// A legacy host record for an Antigravity conversation, which publishes its id under
/// `conversation` in `chat-names.json`.
fn write_live_antigravity_chat(dir: &Path, conversation: &str) {
    let state_root = dir.join(".local").join("state").join("multiprompt");
    let host = state_root.join("agent-host");
    fs::create_dir_all(&host).unwrap();
    let stem = &sha256_hex(format!("antigravity:{conversation}").as_bytes())[..32];
    let pid = std::process::id();
    fs::write(
        host.join(format!("{stem}.config.json")),
        format!(r#"{{"enabled":true,"provider":"antigravity","sid":"{conversation}"}}"#),
    )
    .unwrap();
    fs::write(
        host.join(format!("{stem}.state.json")),
        format!(r#"{{"pid":{pid},"provider":"antigravity","conversation":"{conversation}"}}"#),
    )
    .unwrap();
    fs::write(
        state_root.join("chat-names.json"),
        format!(r#"{{"live-agy":{{"name":"Multi Bot Rust","conversation":"{conversation}"}}}}"#),
    )
    .unwrap();
}

#[path = "tests/discovery.rs"]
mod discovery;
#[path = "tests/history_delta.rs"]
mod history_delta;
#[path = "tests/history_page.rs"]
mod history_page;
#[path = "tests/large_history.rs"]
mod large_history;
#[path = "tests/lifecycle.rs"]
mod lifecycle;
#[path = "tests/messages.rs"]
mod messages;
#[path = "tests/scrubbing.rs"]
mod scrubbing;
#[path = "tests/summary.rs"]
mod summary;
#[path = "tests/superseded.rs"]
mod superseded;
