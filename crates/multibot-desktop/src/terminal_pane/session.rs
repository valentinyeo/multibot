use super::*;

type PtyWriter = Mutex<Box<dyn Write + Send>>;

fn write_to_pty(writer: &PtyWriter, bytes: &[u8]) {
    if let Ok(mut writer) = writer.lock() {
        let _ = writer.write_all(bytes);
        let _ = writer.flush();
    }
}

pub(crate) struct TerminalSession {
    pub target: TerminalTarget,
    /// The exact program/argv this session started, kept for the header and tests.
    pub command: TerminalCommand,
    pub(super) state: Arc<Mutex<TerminalEmulator>>,
    master: Box<dyn MasterPty + Send>,
    writer: Arc<PtyWriter>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    killer: Option<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
    reader_stop: Arc<AtomicBool>,
    /// Set by the reader thread once the PTY is closed, before its final wake.
    pub(super) reader_eof: Arc<AtomicBool>,
    /// Bytes read from the PTY so far; tests assert this rises after real output.
    #[cfg(test)]
    bytes_seen: Arc<AtomicU64>,
    /// Bumped when the reader thread ends, so tests can observe PTY teardown.
    #[cfg(test)]
    generation: Arc<AtomicU64>,
    size: TerminalSize,
    exited: bool,
}

impl TerminalSession {
    /// Spawns the interactive PTY and its reader thread. This is the only place a
    /// process starts, and it is only reached while the pane is opening.
    ///
    /// `wake` fires once per PTY read batch so the GPUI view redraws exactly when new
    /// bytes exist. No timer, no polling loop.
    pub(crate) fn spawn_command(
        target: TerminalTarget,
        command: TerminalCommand,
        size: TerminalSize,
        wake: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    ) -> Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(size.pty_size())
            .context("opening portable PTY")?;
        let builder = command.to_builder();
        let child = pair
            .slave
            .spawn_command(builder)
            .with_context(|| format!("spawning {}", command.program))?;
        // The slave side must go away in the parent or the PTY never reports EOF.
        drop(pair.slave);
        let mut reader = pair
            .master
            .try_clone_reader()
            .context("cloning PTY reader")?;
        let writer: Arc<PtyWriter> = Arc::new(Mutex::new(
            pair.master.take_writer().context("taking PTY writer")?,
        ));
        let killer = child.clone_killer();

        let state = Arc::new(Mutex::new(TerminalEmulator::new(size)));
        let reader_stop = Arc::new(AtomicBool::new(false));
        let reader_eof = Arc::new(AtomicBool::new(false));
        #[cfg(test)]
        let bytes_seen = Arc::new(AtomicU64::new(0));
        #[cfg(test)]
        let generation = Arc::new(AtomicU64::new(1));

        let thread_state = state.clone();
        let thread_stop = reader_stop.clone();
        let thread_eof = reader_eof.clone();
        // Weak, so dropping the session still closes the PTY input right away.
        let thread_writer: Weak<PtyWriter> = Arc::downgrade(&writer);
        #[cfg(test)]
        let thread_bytes = bytes_seen.clone();
        #[cfg(test)]
        let local_gen = generation.clone();
        let wake = wake.clone();
        std::thread::Builder::new()
            .name("multibot-term-reader".to_string())
            .spawn(move || {
                let mut buffer = [0u8; PTY_READ_BUFFER];
                loop {
                    if thread_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(n) => {
                            #[cfg(test)]
                            thread_bytes.fetch_add(n as u64, Ordering::Relaxed);
                            // The emulator lock ends here, before the writer lock is taken.
                            let replies = thread_state
                                .lock()
                                .map(|mut emulator| emulator.advance(&buffer[..n]))
                                .unwrap_or_default();
                            if !replies.is_empty()
                                && let Some(writer) = thread_writer.upgrade()
                            {
                                write_to_pty(&writer, replies.concat().as_bytes());
                            }
                            // Exactly one wake-up per read batch: demand-driven, no timer.
                            // GPUI's headless test scheduler refuses foreground wakes
                            // raised from another thread, so tests read the grid directly.
                            #[cfg(not(test))]
                            if let Some(wake) = wake.as_ref() {
                                let _ = wake.send(());
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                thread_eof.store(true, Ordering::Release);
                #[cfg(test)]
                local_gen.fetch_add(1, Ordering::Relaxed);
                // A closed PTY is an event too: wake once so the pane can report the exit.
                #[cfg(not(test))]
                if let Some(wake) = wake.as_ref() {
                    let _ = wake.send(());
                }
                let _ = &wake;
            })
            .context("spawning PTY reader thread")?;

        Ok(Self {
            target,
            command,
            state,
            master: pair.master,
            writer,
            child,
            killer: Some(killer),
            reader_stop,
            reader_eof,
            #[cfg(test)]
            bytes_seen,
            #[cfg(test)]
            generation,
            size,
            exited: false,
        })
    }

    /// Sends bytes typed in the pane to the PTY.
    pub(crate) fn write(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || self.exited {
            return;
        }
        write_to_pty(&self.writer, bytes);
    }

    pub(crate) fn resize(&mut self, size: TerminalSize) {
        if size == self.size {
            return;
        }
        self.size = size;
        let _ = self.master.resize(size.pty_size());
        if let Ok(mut emulator) = self.state.lock() {
            emulator.resize(size);
        }
    }

    pub(crate) fn snapshot(&self) -> TerminalScreen {
        match self.state.lock() {
            Ok(emulator) => emulator.snapshot(),
            Err(poisoned) => poisoned.into_inner().snapshot(),
        }
    }

    #[cfg(test)]
    pub(crate) fn read_bytes(&self) -> u64 {
        self.bytes_seen.load(Ordering::Relaxed)
    }

    pub(crate) fn request_reader_stop(&self) {
        self.reader_stop.store(true, Ordering::Relaxed);
    }

    /// Clears the visible grid and asks the shell to repaint a fresh prompt.
    pub(crate) fn clear(&mut self) {
        if self.exited {
            return;
        }
        // Ask the remote/local shell to repaint a clean prompt.
        self.write(b"\x0c");
        if let Ok(mut emulator) = self.state.lock() {
            emulator.clear();
        }
    }

    /// Scrolls the visible grid through scrollback. `delta > 0` moves toward older lines.
    pub(crate) fn scroll(&mut self, delta: i32) {
        if let Ok(mut emulator) = self.state.lock() {
            emulator.scroll(delta);
        }
    }

    pub(crate) fn bracketed_paste(&self) -> bool {
        self.state
            .lock()
            .map(|emulator| emulator.bracketed_paste())
            .unwrap_or(false)
    }

    /// Formatted bytes for a clipboard paste, honouring bracketed-paste mode.
    pub(crate) fn paste_bytes(&self, text: &str) -> Vec<u8> {
        let normalised = text.replace("\r\n", "\n");
        if self.bracketed_paste() {
            let mut bytes = Vec::with_capacity(normalised.len() + 12);
            bytes.extend_from_slice(b"\x1b[200~");
            bytes.extend_from_slice(normalised.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            bytes
        } else {
            normalised.into_bytes()
        }
    }

    /// True once the child exited or the PTY closed. The PTY can close a moment before the
    /// child is reaped, and no later wake would come to notice the exit.
    pub(crate) fn poll_exited(&mut self) -> bool {
        if self.exited {
            return true;
        }
        self.exited =
            self.reader_eof.load(Ordering::Acquire) || !matches!(self.child.try_wait(), Ok(None));
        self.exited
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        // Order matters: stop the reader, kill the child, then let the PTY master drop
        // so the slave sees EOF and no orphan shell survives a closed pane.
        self.reader_stop.store(true, Ordering::Relaxed);
        if let Some(mut killer) = self.killer.take() {
            let _ = killer.kill();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
