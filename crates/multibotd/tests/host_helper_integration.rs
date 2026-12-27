//! Drives the host helper through the real daemon binary, on Linux and Windows alike.

use multibot_proto::{ClientRequest, HostHelperCommand, ServerEvent, decode_line, encode_line};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// A cold PowerShell start on a busy CI runner takes many seconds.
const REPLY_TIMEOUT: Duration = Duration::from_secs(90);

struct Daemon {
    child: Child,
    stdin: Option<ChildStdin>,
    events: Receiver<ServerEvent>,
    home: PathBuf,
}

impl Daemon {
    fn start(tag: &str, args: &[&str], env: Option<&str>) -> Self {
        let home =
            std::env::temp_dir().join(format!("multibotd-host-helper-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_multibotd"));
        command
            .arg("--stdio")
            .args(args)
            .env("MULTIBOT_DISABLE_HUB", "1")
            .env("HOME", &home)
            .env_remove("MULTIBOT_ENABLE_HOST_HELPER")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(value) = env {
            command.env("MULTIBOT_ENABLE_HOST_HELPER", value);
        }
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, events) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(decode_line(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            events,
            home,
        }
    }

    fn send(&mut self, id: &str, command: HostHelperCommand) {
        self.request(&ClientRequest::HostHelper {
            id: id.into(),
            command,
        });
    }

    fn request(&mut self, request: &ClientRequest) {
        let line = encode_line(request).unwrap();
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    fn reply(&self, expected_id: &str) -> Result<Value, String> {
        loop {
            let event = self.events.recv_timeout(REPLY_TIMEOUT).unwrap();
            let ServerEvent::HostHelperResult {
                id,
                ok,
                data,
                error,
            } = event
            else {
                continue;
            };
            assert_eq!(id, expected_id);
            assert_eq!(ok, error.is_none());
            return error.map_or_else(|| Ok(data.unwrap()), Err);
        }
    }

    fn ask(&mut self, id: &str, command: HostHelperCommand) -> Result<Value, String> {
        self.send(id, command);
        self.reply(id)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn shell(command: &str) -> HostHelperCommand {
    HostHelperCommand::Shell {
        command: command.into(),
        timeout_secs: Some(60),
    }
}

#[test]
fn a_daemon_refuses_host_commands_by_default() {
    let mut daemon = Daemon::start("off", &[], None);
    let refused = Err("host helper is disabled on this daemon".to_string());
    assert_eq!(daemon.ask("h1", HostHelperCommand::Status), refused);
    assert_eq!(daemon.ask("h2", shell("echo ok")), refused);
}

#[test]
fn a_daemon_without_a_hub_reports_no_laptops_and_ignores_stream_messages() {
    let mut daemon = Daemon::start("no-hub", &[], None);
    let channel_id = String::from("s1");
    for request in [
        ClientRequest::Hello {
            client_version: "test".into(),
            queue_snapshots: false,
            bridge_machines: true,
        },
        ClientRequest::BridgeStreamData {
            channel_id: channel_id.clone(),
            line: "{}".into(),
        },
        ClientRequest::BridgeStreamClose { channel_id },
        ClientRequest::Ping { nonce: 1 },
    ] {
        daemon.request(&request);
    }
    let next = || daemon.events.recv_timeout(REPLY_TIMEOUT).unwrap();
    assert!(matches!(next(), ServerEvent::HelloAck { .. }));
    let machines = Vec::new();
    assert_eq!(next(), ServerEvent::BridgeMachines { machines });
    assert!(matches!(next(), ServerEvent::Pong { nonce: 1, .. }));
}

#[test]
fn the_flag_enables_status_and_shell() {
    let mut daemon = Daemon::start("flag", &["--enable-host-helper"], None);
    let status = daemon.ask("h1", HostHelperCommand::Status).unwrap();
    assert_eq!(status["os"], std::env::consts::OS);
    assert_eq!(status["pid"], daemon.child.id());

    let print_ok = if cfg!(windows) {
        "Write-Output ok"
    } else {
        "echo ok"
    };
    let output = daemon.ask("h2", shell(print_ok)).unwrap();
    assert_eq!(output["exit_code"], 0, "{output}");
    assert_eq!(output["stdout"].as_str().unwrap().trim(), "ok", "{output}");
    assert_eq!(output["stderr"], "", "{output}");
}

#[test]
fn the_variable_enables_it_and_a_reply_survives_the_end_of_input() {
    let mut daemon = Daemon::start("env", &[], Some("1"));
    daemon.send("h1", shell("echo ok"));
    daemon.stdin = None;
    let output = daemon.reply("h1").unwrap();
    assert_eq!(output["stdout"].as_str().unwrap().trim(), "ok", "{output}");
    assert!(daemon.child.wait().unwrap().success());
}

#[cfg(windows)]
#[test]
fn windows_desktop_commands_answer() {
    let mut daemon = Daemon::start("desktop", &["--enable-host-helper"], None);

    let listing = daemon
        .ask(
            "ps",
            HostHelperCommand::Ps {
                sort: None,
                limit: Some(200),
                name: Some("MULTIBOTD".into()),
            },
        )
        .unwrap();
    let pid = daemon.child.id();
    let processes = listing["processes"].as_array().unwrap();
    assert!(processes.iter().any(|row| row["pid"] == pid), "{listing}");

    // Quotes, a variable and non-ASCII text must arrive as typed.
    for text in ["it's \"$HOME\" ü 🙂\r\nline two", ""] {
        let set = HostHelperCommand::Clip {
            set: Some(text.into()),
        };
        daemon.ask("set", set).unwrap();
        let clip = daemon
            .ask("get", HostHelperCommand::Clip { set: None })
            .unwrap();
        assert_eq!(clip["text"], text);
    }

    let shot = daemon.ask("shot", HostHelperCommand::Screenshot).unwrap();
    assert!(shot["width"].as_u64().unwrap() > 0);
    let png = shot["data_base64"].as_str().unwrap();
    assert!(png.starts_with("iVBORw0KGgo"), "not a PNG");

    let notice = HostHelperCommand::Notify {
        message: "It's done".into(),
        title: None,
    };
    daemon.ask("notify", notice).unwrap();
}

#[cfg(windows)]
#[test]
fn a_windows_shell_timeout_keeps_partial_output() {
    let mut daemon = Daemon::start("timeout", &["--enable-host-helper"], None);
    let slow = HostHelperCommand::Shell {
        command: "Write-Output started; Start-Sleep -Seconds 100".into(),
        timeout_secs: Some(15),
    };
    let error = daemon.ask("slow", slow).unwrap_err();
    assert!(error.contains("stopped after 15 seconds"), "{error}");
}

#[cfg(windows)]
#[test]
fn only_one_host_bridge_keeps_running() {
    let data = std::env::temp_dir().join(format!("multibotd-host-bridge-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ssh_hosts":[]}"#).unwrap();
    let start = || {
        Command::new(env!("CARGO_BIN_EXE_multibotd"))
            .arg("--host-bridge")
            .env("MULTIBOT_DATA_DIR", &data)
            .stdin(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut bridges = [start(), start()];
    let deadline = std::time::Instant::now() + REPLY_TIMEOUT;
    let stopped = loop {
        let stopped = bridges
            .iter_mut()
            .position(|bridge| bridge.try_wait().unwrap().is_some());
        if let Some(stopped) = stopped {
            break stopped;
        }
        assert!(std::time::Instant::now() < deadline, "both bridges run");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(bridges[stopped].wait().unwrap().success());
    std::thread::sleep(Duration::from_secs(1));
    let running = &mut bridges[1 - stopped];
    assert!(running.try_wait().unwrap().is_none());
    running.kill().unwrap();
    running.wait().unwrap();
    let _ = std::fs::remove_dir_all(data);
}
