#![cfg(unix)]
//! `StageSecrets` over the real `--stdio` protocol, with a fake `op` on `PATH`.

use multibot_proto::{ClientRequest, SecretInput, ServerEvent, decode_line, encode_line};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

struct Daemon {
    home: PathBuf,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    _child: Child,
}

impl Daemon {
    fn start(tag: &str, fake_op: Option<&str>) -> Self {
        let home =
            std::env::temp_dir().join(format!("multibotd-stage-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        if let Some(script) = fake_op {
            let op = bin.join("op");
            fs::write(&op, script).unwrap();
            fs::set_permissions(&op, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
            .arg("--stdio")
            .env("MULTIBOT_DISABLE_HUB", "1")
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("TMUX_TMPDIR", &home)
            .env_remove("TMUX")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            _child: child,
            home,
        }
    }

    /// Sends one request and returns the raw answer line with its decoded event.
    async fn stage(&mut self, secrets: Vec<SecretInput>) -> (String, ServerEvent) {
        let request = ClientRequest::StageSecrets {
            request_id: "r1".into(),
            secrets,
        };
        let line = encode_line(&request).unwrap();
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
        loop {
            let line = tokio::time::timeout(Duration::from_secs(20), self.lines.next_line())
                .await
                .expect("timed out waiting for the daemon")
                .unwrap()
                .expect("daemon closed stdout");
            let event = decode_line::<ServerEvent>(&line).unwrap();
            if matches!(
                event,
                ServerEvent::SecretsStaged { .. } | ServerEvent::Error { .. }
            ) {
                return (line, event);
            }
        }
    }

    fn stored(&self) -> usize {
        fs::read_dir(self.home.join(".multibot/secrets")).map_or(0, Iterator::count)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn plain(name: &str, value: &str) -> SecretInput {
    SecretInput {
        name: name.into(),
        value: Some(value.into()),
        op_ref: None,
    }
}

fn from_op(name: &str, op_ref: &str) -> SecretInput {
    SecretInput {
        name: name.into(),
        value: None,
        op_ref: Some(op_ref.into()),
    }
}

fn failure(event: ServerEvent) -> String {
    let ServerEvent::Error { code, message } = event else {
        panic!("expected an error: {event:?}");
    };
    assert_eq!(code, "stage_secrets_failed");
    message
}

#[tokio::test]
async fn stage_secrets_stores_values_and_1password_items_in_private_files() {
    // Records its arguments, then answers like `op read`.
    let mut daemon = Daemon::start(
        "ok",
        Some("#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/op-args\"\necho from-1password\n"),
    );
    let secrets_dir = daemon.home.join(".multibot/secrets");
    fs::create_dir_all(&secrets_dir).unwrap();
    let old = secrets_dir.join("OLD-1.secret");
    fs::File::create(&old)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(25 * 3600))
        .unwrap();

    let (line, event) = daemon
        .stage(vec![
            plain("PASTED", "pasted-value"),
            from_op("STRIPE", "op://prod/stripe/key"),
        ])
        .await;
    assert!(!line.contains("pasted-value"), "{line}");
    assert!(!line.contains("from-1password"), "{line}");
    let ServerEvent::SecretsStaged {
        request_id,
        references,
    } = event
    else {
        panic!("unexpected answer: {line}");
    };
    assert_eq!(request_id, "r1");
    let names: Vec<_> = references.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["PASTED", "STRIPE"]);
    for (reference, value) in references.iter().zip(["pasted-value", "from-1password"]) {
        let path = Path::new(&reference.path);
        assert_eq!(path.parent(), Some(secrets_dir.as_path()));
        assert_eq!(fs::read_to_string(path).unwrap(), value);
        let mode = fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let mode = fs::metadata(&secrets_dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert_eq!(
        fs::read_to_string(daemon.home.join("op-args")).unwrap(),
        "read\n--\nop://prod/stripe/key\n"
    );
    assert!(!old.exists(), "secrets older than 24 hours are swept");
}

#[tokio::test]
async fn stage_secrets_refuses_bad_names_and_shell_input_without_running_op() {
    let mut daemon = Daemon::start("bad", Some("#!/bin/sh\necho ran > \"$HOME/op-ran\"\n"));
    for secret in [
        plain("../../escape", "hidden-value"),
        from_op("REF", "op://vault/item/$(touch pwned)"),
        from_op("REF", "op://vault/item/a;id"),
    ] {
        let (line, event) = daemon.stage(vec![secret]).await;
        assert!(failure(event).starts_with("r1: "));
        assert!(!line.contains("hidden-value"), "{line}");
    }
    assert!(!daemon.home.join("op-ran").exists());
    assert_eq!(daemon.stored(), 0);
}

#[tokio::test]
async fn stage_secrets_explains_a_missing_or_signed_out_1password() {
    let mut missing = Daemon::start("missing", None);
    let (_, event) = missing.stage(vec![from_op("KEY", "op://v/i/f")]).await;
    assert!(failure(event).contains("not installed"));

    let mut signed_out = Daemon::start(
        "signedout",
        Some("#!/bin/sh\necho '[ERROR] account is not signed in' >&2\nexit 1\n"),
    );
    // One failing reference means nothing is stored, the plain value included.
    let (_, event) = signed_out
        .stage(vec![
            plain("PASTED", "pasted-value"),
            from_op("KEY", "op://v/i/f"),
        ])
        .await;
    assert!(failure(event).contains("op signin"));
    assert_eq!(signed_out.stored(), 0);

    // The daemon is still there for the next request.
    let (_, event) = signed_out
        .stage(vec![plain("PASTED", "pasted-value")])
        .await;
    assert!(matches!(event, ServerEvent::SecretsStaged { .. }));
    assert_eq!(signed_out.stored(), 1);
}
