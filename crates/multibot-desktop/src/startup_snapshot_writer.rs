use anyhow::{Result, anyhow};
use multibot_core::startup_snapshot::{StartupSnapshot, save_to_path};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Default)]
struct Pending {
    snapshot: Option<StartupSnapshot>,
    submitted: u64,
    completed: u64,
    flushing: bool,
    stopping: bool,
    error: Option<String>,
}

/// One bounded pending snapshot; serialization and atomic replacement run on the writer thread.
#[derive(Debug)]
pub struct StartupSnapshotWriter {
    shared: Arc<(Mutex<Pending>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl StartupSnapshotWriter {
    pub fn new(path: PathBuf) -> Result<Self> {
        Self::start(move |snapshot| save_to_path(&path, snapshot))
    }

    fn start(write: impl Fn(&StartupSnapshot) -> Result<()> + Send + 'static) -> Result<Self> {
        let shared = Arc::new((Mutex::new(Pending::default()), Condvar::new()));
        let worker = shared.clone();
        let thread = thread::Builder::new()
            .name("startup-snapshot-writer".into())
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
                            .wait_timeout_while(state, Duration::from_secs(5), |s| {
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

    pub fn save(&self, snapshot: &StartupSnapshot) {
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

impl Drop for StartupSnapshotWriter {
    fn drop(&mut self) {
        if let Err(err) = self.flush() {
            eprintln!("Startup snapshot save failed: {err:#}");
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

    #[test]
    fn coalesces_off_thread_and_flush_persists_latest() {
        let caller = thread::current().id();
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = StartupSnapshotWriter::start(move |snapshot| {
            assert_ne!(thread::current().id(), caller);
            tx.send(snapshot.clone()).unwrap();
            Ok(())
        })
        .unwrap();
        let mut snapshot = StartupSnapshot::default();
        writer.save(&snapshot);
        snapshot.last_surface = "inbox".into();
        writer.save(&snapshot);
        writer.flush().unwrap();
        let written: Vec<_> = rx.try_iter().collect();
        assert_eq!(written, vec![snapshot]);
    }

    #[test]
    fn flush_reports_write_failure() {
        let writer = StartupSnapshotWriter::start(|_| Err(anyhow!("disk unavailable"))).unwrap();
        writer.save(&StartupSnapshot::default());
        assert!(
            writer
                .flush()
                .unwrap_err()
                .to_string()
                .contains("disk unavailable")
        );
    }
}
