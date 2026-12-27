//! Drives the shared hub on Windows through the real daemon binary.
//!
//! Windows has no variable that moves the profile folder, so this uses the real one and only runs
//! on CI. It is one test, because all of it shares the one hub of that profile.
#![cfg(windows)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(30);

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    events: Receiver<Value>,
}

impl Client {
    fn start(args: &[&str], env: &[(&str, &Path)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
            .args(args)
            .env("MULTIBOT_HUB_IDLE_MS", "1000")
            .env_remove("MULTIBOT_DISABLE_HUB")
            .env_remove("MULTIBOT_PROJECTS_DIR")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, events) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(serde_json::from_str(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            events,
        }
    }

    fn send(&mut self, request: Value) {
        let line = format!("{request}\n");
        self.stdin.as_mut().unwrap().write_all(line.as_bytes()).unwrap();
    }

    fn event(&self, name: &str) -> Value {
        loop {
            let event = self.events.recv_timeout(LIMIT).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_ne!(event["event"], "error", "{event}");
            if event["event"] == name {
                return event;
            }
        }
    }

    /// The process that answers this client.
    fn daemon_pid(&mut self) -> u64 {
        self.send(json!({"op":"hello","client_version":"0.1.0"}));
        self.event("hello_ack")["pid"].as_u64().unwrap()
    }

    /// The project folders this client is offered.
    fn project_dirs(&mut self) -> String {
        self.send(json!({"op":"list_project_dirs"}));
        self.event("project_dirs").to_string()
    }

    /// Ends the client. Its output must end too, although the hub it may have started runs on.
    fn close(mut self) {
        self.stdin = None;
        let deadline = Instant::now() + LIMIT;
        loop {
            match self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("the hub holds the client's output open"),
            }
        }
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn wait_until_gone(path: &Path) {
    let deadline = Instant::now() + LIMIT;
    while path.exists() {
        assert!(Instant::now() < deadline, "the idle hub does not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn every_client_on_this_computer_shares_one_hub() {
    if std::env::var_os("CI").is_none() {
        eprintln!("skipped: this would use the hub of your own profile");
        return;
    }
    let root: PathBuf = dirs::home_dir().unwrap().join(".multibot");
    let endpoint = root.join("hub.tcp.json");
    let projects = std::env::temp_dir().join(format!("mb-hub-projects-{}", std::process::id()));
    std::fs::create_dir_all(projects.join("only-with-the-setting")).unwrap();

    // What a hub leaves behind when it is killed.
    std::fs::create_dir_all(&root).unwrap();
    let stale = json!({"port":9,"token":"t","pid":u32::MAX / 2,"binary_hash":"old"});
    std::fs::write(&endpoint, stale.to_string()).unwrap();

    // A bridged stream starts the daemon without arguments. Both start at once.
    let mut desktop = Client::start(&["--stdio"], &[]);
    let mut bridged = Client::start(&[], &[]);
    let hub = desktop.daemon_pid();
    assert_eq!(bridged.daemon_pid(), hub);
    assert_ne!(hub, u64::from(desktop.child.id()));
    assert_ne!(hub, u64::from(bridged.child.id()));
    let published: Value = serde_json::from_slice(&std::fs::read(&endpoint).unwrap()).unwrap();
    assert_eq!(published["pid"], hub);

    let mut direct = Client::start(&["--stdio"], &[("MULTIBOT_DISABLE_HUB", Path::new("1"))]);
    assert_eq!(direct.daemon_pid(), u64::from(direct.child.id()));
    direct.close();

    // The desktop restarts its client to change the projects folder. A bridged one has no say.
    assert!(!desktop.project_dirs().contains("only-with-the-setting"));
    desktop.close();
    let mut desktop = Client::start(&["--stdio"], &[("MULTIBOT_PROJECTS_DIR", projects.as_path())]);
    assert_eq!(desktop.daemon_pid(), hub);
    assert!(desktop.project_dirs().contains("only-with-the-setting"));
    bridged.close();
    let mut bridged = Client::start(&[], &[]);
    assert_eq!(bridged.daemon_pid(), hub);
    assert!(bridged.project_dirs().contains("only-with-the-setting"));

    desktop.close();
    bridged.close();
    wait_until_gone(&endpoint);
    std::fs::remove_dir_all(projects).unwrap();
}
