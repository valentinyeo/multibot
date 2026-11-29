use super::*;
use crate::providers::read_history_page;
use std::fs;
use std::sync::atomic::AtomicU64;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("multibotd-proc-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
fn fake_agy(home: &Path) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("fake-agy");
    let log = home.join("fake-agy.log");
    let mut script = String::from("#!/bin/sh\n");
    script.push_str(&format!(
        "printf 'ARGV %s\\n' \"$*\" >> {}\n",
        log.display()
    ));
    // Echo the conversation the CLI was resumed on, like the real `agy` init event does.
    script.push_str("conv=fake-conv\n");
    script.push_str("while [ $# -gt 0 ]; do\n");
    script.push_str("  if [ \"$1\" = \"--conversation\" ]; then conv=\"$2\"; fi\n");
    script.push_str("  shift\n");
    script.push_str("done\n");
    script.push_str("printf '{\"event\":\"init\",\"conversation_id\":\"%s\"}\\n' \"$conv\"\n");
    script.push_str("while IFS= read -r line; do\n");
    script.push_str(&format!(
        "  printf 'STDIN %s\\n' \"$line\" >> {}\n",
        log.display()
    ));
    script.push_str(
            "  printf '{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"agent_response\",\"step_index\":1,\"state\":\"DONE\",\"text_delta\":\"reply\"}}\\n'\n",
        );
    script.push_str("  printf '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\"}}\\n'\n");
    script.push_str("done\n");
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

/// Waits for the process that owns the log to write `needle`.
///
/// The child runs on its own process and its stdin writer is a task on this runtime, so the
/// wait has to yield. A busy machine can take a few seconds to schedule either one.
#[cfg(unix)]
async fn wait_for_log_line(log: &Path, needle: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let body = fs::read_to_string(log).unwrap_or_default();
        if let Some(line) = body.lines().find(|l| l.contains(needle)) {
            return line.to_string();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "never saw {needle:?} in {}: {:?}",
        log.display(),
        fs::read_to_string(log).unwrap_or_default()
    );
}

#[path = "process/tests/antigravity.rs"]
mod antigravity;
#[path = "process/tests/harness.rs"]
mod harness;
#[path = "process/tests/lifecycle.rs"]
mod lifecycle;
#[path = "process/tests/parity_matrix.rs"]
mod parity_matrix;
#[path = "process/tests/options.rs"]
mod options;
#[path = "process/tests/queue.rs"]
mod queue;
#[path = "process/tests/shell.rs"]
mod shell;
#[path = "process/tests/stream.rs"]
mod stream;
