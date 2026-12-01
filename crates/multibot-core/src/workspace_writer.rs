use crate::workspaces::WorkspaceStore;
use anyhow::{Result, anyhow};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Default)]
struct Pending {
    snapshot: Option<WorkspaceStore>,
    submitted: u64,
    completed: u64,
    flushing: bool,
    stopping: bool,
    error: Option<String>,
}

/// One bounded pending snapshot; serialization and atomic replacement run on the writer thread.
#[derive(Debug)]
pub struct WorkspaceWriter {
    shared: Arc<(Mutex<Pending>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl WorkspaceWriter {
    pub fn new(path: PathBuf) -> Result<Self> {
        Self::start(move |snapshot| snapshot.save_to(&path))
    }

    fn start(write: impl Fn(&WorkspaceStore) -> Result<()> + Send + 'static) -> Result<Self> {
        let shared = Arc::new((Mutex::new(Pending::default()), Condvar::new()));
        let worker = shared.clone();
        let thread = thread::Builder::new()
            .name("workspace-writer".into())
            .spawn(move || {
                let (lock, wake) = &*worker;
                let mut state = lock.lock().unwrap();
                loop {
                    while state.snapshot.is_none() && !state.stopping {
                        state = wake.wait(state).unwrap();
                    }
                    if state.snapshot.is_none() && state.stopping {
                        break;
                    }
                    if !state.flushing && !state.stopping {
                        state = wake
                            .wait_timeout_while(state, Duration::from_millis(25), |s| {
                                !s.flushing && !s.stopping
                            })
                            .unwrap()
                            .0;
                    }
                    let snapshot = state.snapshot.take().unwrap();
                    let generation = state.submitted;
                    drop(state);
                    let result = write(&snapshot);
                    state = lock.lock().unwrap();
                    state.error = result.err().map(|err| format!("{err:#}"));
                    state.completed = generation;
                    wake.notify_all();
                }
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn save(&self, snapshot: &WorkspaceStore) {
        let snapshot = snapshot.clone();
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        state.snapshot = Some(snapshot);
        state.submitted += 1;
        wake.notify_all();
    }

    /// Waits until the latest snapshot submitted before this call has reached disk.
    pub fn flush(&self) -> Result<()> {
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        let target = state.submitted;
        state.flushing = true;
        wake.notify_all();
        while state.completed < target {
            state = wake.wait(state).unwrap();
        }
        state.flushing = false;
        match &state.error {
            Some(error) => Err(anyhow!(error.clone())),
            None => Ok(()),
        }
    }
}

impl Drop for WorkspaceWriter {
    fn drop(&mut self) {
        if let Err(err) = self.flush() {
            eprintln!("Workspace save failed: {err:#}");
        }
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap().stopping = true;
        wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "multibot-writer-{label}-{}-{}.json",
            std::process::id(),
            crate::workspaces::now_unix_ms()
        ))
    }

    #[test]
    fn coalesces_off_thread_and_flush_persists_latest() {
        let path = path("coalesce");
        let output = path.clone();
        let caller = thread::current().id();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (written_tx, written_rx) = mpsc::channel();
        let writes = std::sync::atomic::AtomicUsize::new(0);
        let writer = WorkspaceWriter::start(move |snapshot| {
            assert_ne!(thread::current().id(), caller);
            if writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }
            snapshot.save_to(&output)?;
            written_tx.send(()).unwrap();
            Ok(())
        })
        .unwrap();
        let mut store = WorkspaceStore::new();
        writer.save(&store);
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        for i in 0..100 {
            store.recents_section_collapsed = i != 0;
            writer.save(&store);
        }
        assert!(!path.exists());
        release_tx.send(()).unwrap();
        writer.flush().unwrap();
        assert_eq!(written_rx.try_iter().count(), 2);
        assert!(
            WorkspaceStore::load_from(&path)
                .unwrap()
                .recents_section_collapsed
        );
        drop(writer);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn drop_flushes_pending_snapshot() {
        let path = path("drop");
        {
            let writer = WorkspaceWriter::new(path.clone()).unwrap();
            let mut store = WorkspaceStore::new();
            store.recents_section_collapsed = true;
            writer.save(&store);
        }
        assert!(
            WorkspaceStore::load_from(&path)
                .unwrap()
                .recents_section_collapsed
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn flush_reports_write_failure() {
        let writer = WorkspaceWriter::start(|_| Err(anyhow!("disk unavailable"))).unwrap();
        writer.save(&WorkspaceStore::new());
        assert!(
            writer
                .flush()
                .unwrap_err()
                .to_string()
                .contains("disk unavailable")
        );
    }
}
