use super::*;

fn temp_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "multibotd-turn-owner-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn recorded_pid(home: &Path, session_id: &str) -> Option<u32> {
    read_record(&record_path(home, session_id).unwrap(), session_id).map(|record| record.pid)
}

#[test]
fn clear_leaves_the_record_of_a_newer_process() {
    let home = temp_home("newer");
    record_active_child(&home, "chat", AgentKind::Claude, 111);
    record_active_child(&home, "chat", AgentKind::Claude, 222);
    clear_active_child(&home, "chat", 111);
    assert_eq!(recorded_pid(&home, "chat"), Some(222));
    clear_active_child(&home, "chat", 222);
    assert!(!record_path(&home, "chat").unwrap().exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn unsafe_ids_and_unknown_pids_are_never_written() {
    let home = temp_home("unsafe");
    record_active_child(&home, "../escape", AgentKind::Pi, 111);
    record_active_child(&home, "chat", AgentKind::Pi, 0);
    clear_active_child(&home, "chat", 0);
    assert!(!home.join(".multibot").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn process_exit_clears_the_record_after_its_slot_is_gone() {
    let home = temp_home("exit");
    let (out, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    record_active_child(&home, "chat", AgentKind::Codex, 111);
    mgr.on_process_exit("chat", 111);
    assert_eq!(recorded_pid(&home, "chat"), None);
    fs::remove_dir_all(home).unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn a_live_process_has_a_stable_start_time() {
    let start = process_start(std::process::id());
    assert!(start.is_some_and(|start| start > 0));
    assert_eq!(start, process_start(std::process::id()));
    assert_eq!(process_start(0), None);
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;

    /// A child this test owns, killed and reaped however the test ends.
    struct Sleeper(std::process::Child);

    impl Sleeper {
        fn spawn() -> Self {
            Self(
                std::process::Command::new("sleep")
                    .arg("30")
                    .spawn()
                    .unwrap(),
            )
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }

        fn running(&mut self) -> bool {
            self.0.try_wait().unwrap().is_none()
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        child.id()
    }

    fn write_record(home: &Path, child: u32, start: u64, owner: u32, owner_start: Option<u64>) {
        let path = record_path(home, "chat").unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut record = json!({
            "pid": child,
            "owner_pid": owner,
            "agent": "codex",
            "session_id": "chat",
            "linux_start_ticks": start,
            "started_at_ms": 1,
        });
        if let Some(start) = owner_start {
            record["owner_start_ticks"] = json!(start);
        }
        fs::write(path, record.to_string()).unwrap();
    }

    fn reclaim(home: &Path) -> Result<()> {
        reclaim_or_guard_prior_owner(home, "chat", AgentKind::Codex)
    }

    #[test]
    fn stat_parser_survives_spaces_and_parentheses_in_the_program_name() {
        let tail = "S 77 1 1 0 -1 4194304 1 2 3 4 5 6 7 8 20 0 8 0 31144892 405 50";
        for name in ["claude", "Web Content", "foo (bar)", "a) R 9 (b"] {
            assert_eq!(
                parse_proc_stat(&format!("42 ({name}) {tail}")),
                Some(ProcStat {
                    ppid: 77,
                    start_ticks: 31144892
                }),
                "{name}"
            );
        }
        assert_eq!(
            parse_proc_stat(&format!("42 (claude) {}", tail.replacen('S', "Z", 1))),
            None
        );
        assert_eq!(parse_proc_stat("42 (claude) S 77"), None);
        assert_eq!(parse_proc_stat(""), None);
    }

    #[test]
    fn stat_reader_reports_the_real_parent() {
        let child = Sleeper::spawn();
        assert_eq!(
            read_proc_stat(child.pid()).unwrap().ppid,
            std::process::id()
        );
    }

    #[test]
    fn record_is_private_and_describes_the_child_and_its_owner() {
        let home = temp_home("record");
        let child = Sleeper::spawn();
        record_active_child(&home, "chat", AgentKind::Claude, child.pid());
        let path = record_path(&home, "chat").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["pid"], child.pid());
        assert_eq!(value["owner_pid"], std::process::id());
        assert_eq!(value["agent"], "claude");
        assert_eq!(value["session_id"], "chat");
        assert_eq!(
            value["linux_start_ticks"].as_u64(),
            process_start(child.pid())
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn orphan_of_a_dead_daemon_is_stopped() {
        let home = temp_home("orphan");
        let mut child = Sleeper::spawn();
        let start = process_start(child.pid()).unwrap();
        write_record(&home, child.pid(), start, dead_pid(), None);
        reclaim(&home).unwrap();
        let status = child.0.try_wait().unwrap().expect("the orphan must be gone");
        assert_eq!(status.signal(), Some(libc::SIGTERM));
        assert!(!record_path(&home, "chat").unwrap().exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn recycled_owner_pid_does_not_protect_an_orphan() {
        let home = temp_home("recycled-owner");
        let mut child = Sleeper::spawn();
        let unrelated = Sleeper::spawn();
        let start = process_start(child.pid()).unwrap();
        let other_start = process_start(unrelated.pid()).unwrap() + 1;
        write_record(&home, child.pid(), start, unrelated.pid(), Some(other_start));
        reclaim(&home).unwrap();
        assert!(!child.running());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn turn_of_a_live_daemon_is_never_touched() {
        let home = temp_home("live-owner");
        let mut child = Sleeper::spawn();
        let owner = Sleeper::spawn();
        let start = process_start(child.pid()).unwrap();
        for owner_start in [None, process_start(owner.pid())] {
            write_record(&home, child.pid(), start, owner.pid(), owner_start);
            assert_eq!(reclaim(&home).unwrap_err().to_string(), LIVE_OWNER);
            assert!(child.running());
            assert_eq!(recorded_pid(&home, "chat"), Some(child.pid()));
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn own_child_does_not_block_the_next_launch() {
        let home = temp_home("own");
        let mut child = Sleeper::spawn();
        record_active_child(&home, "chat", AgentKind::Codex, child.pid());
        reclaim(&home).unwrap();
        assert!(child.running());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn recycled_child_pid_is_left_running() {
        let home = temp_home("recycled-child");
        let mut unrelated = Sleeper::spawn();
        let start = process_start(unrelated.pid()).unwrap();
        write_record(&home, unrelated.pid(), start + 1, dead_pid(), None);
        reclaim(&home).unwrap();
        assert!(unrelated.running());
        assert!(!record_path(&home, "chat").unwrap().exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn only_a_reparented_claude_counts_as_an_orphan() {
        let claude = b"/home/u/.local/bin/claude\0--resume\0chat\0";
        assert!(is_orphaned_claude(1, claude));
        assert!(!is_orphaned_claude(4242, claude));
        assert!(!is_orphaned_claude(1, b"sleep\x0030\0"));
        assert!(!is_orphaned_claude(1, b""));
    }

    #[test]
    fn claude_with_a_living_parent_keeps_running() {
        let home = temp_home("interactive");
        let stub = home.join("claude-stub");
        fs::write(&stub, "#!/bin/bash\nexec -a claude sleep 30\n").unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        // Through bash, because a freshly written script can be briefly busy to execute.
        let mut child = Sleeper(
            std::process::Command::new("bash")
                .arg(&stub)
                .spawn()
                .unwrap(),
        );
        let sessions = home.join(".claude/sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join(format!("{}.json", child.pid())),
            json!({"sessionId": "chat", "pid": child.pid()}).to_string(),
        )
        .unwrap();
        reclaim_or_guard_prior_owner(&home, "chat", AgentKind::Claude).unwrap();
        assert!(child.running());
        fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn live_daemon_turn_refuses_a_prompt_before_anything_starts() {
        let home = temp_home("refuse");
        let bin = home.join("agent");
        let started = home.join("started");
        fs::write(&bin, format!("#!/bin/sh\ntouch '{}'\n", started.display())).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let child = Sleeper::spawn();
        let owner = Sleeper::spawn();
        let start = process_start(child.pid()).unwrap();
        write_record(&home, child.pid(), start, owner.pid(), None);
        let (out, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), out);
        mgr.set_test_bin_override(Some(bin));
        let error = mgr
            .send_prompt("chat", AgentKind::Pi, home.to_str(), "hello", None, None)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains(LIVE_OWNER), "{error:#}");
        assert!(!started.exists());
        assert!(!mgr.is_session_busy("chat"));
        fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn running_child_is_recorded_until_it_exits() {
        let home = temp_home("lifecycle");
        let (out, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), out);
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id().unwrap();
        mgr.state
            .lock()
            .unwrap()
            .active
            .insert("chat".into(), ActiveSlot::Starting { token: 1 });
        mgr.register_one_shot_child(
            "chat".into(),
            AgentKind::Pi,
            None,
            home.join("chat.jsonl"),
            child,
            1,
        )
        .unwrap();
        assert_eq!(recorded_pid(&home, "chat"), Some(pid));
        signal_stop(pid, true);
        tokio::time::timeout(Duration::from_secs(10), async {
            // The reaper still saves the queue after it frees the slot, and holds `mgr` until then.
            while Arc::strong_count(&mgr) > 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the killed child must be reaped");
        assert_eq!(recorded_pid(&home, "chat"), None);
        fs::remove_dir_all(home).unwrap();
    }
}
