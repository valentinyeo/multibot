use super::*;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

static WATCH_TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = WATCH_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("multibotd-watch-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

async fn recv_matching<F>(
    rx: &mut mpsc::UnboundedReceiver<ServerEvent>,
    timeout: Duration,
    mut pred: F,
) -> Option<ServerEvent>
where
    F: FnMut(&ServerEvent) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if pred(&ev) {
            return Some(ev);
        }
    }
    None
}

#[path = "watcher/tests/directory.rs"]
mod directory;
#[path = "watcher/tests/large_transcripts.rs"]
mod large_transcripts;
#[path = "watcher/tests/session.rs"]
mod session;
