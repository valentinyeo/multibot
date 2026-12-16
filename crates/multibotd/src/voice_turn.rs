//! One-shot text turn for the secondary voice call conversation.
//!
//! Runs an isolated, read-only agent turn on the host's existing authenticated CLI
//! subscription. It never touches `ProcessManager`, session queues, or `ActiveSlot`, so a
//! live chat keeps working at full speed while a voice turn is answered.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Hard ceiling on one voice turn. Voice answers must feel instant, and the child is killed
/// when the deadline passes.
pub(crate) const VOICE_TURN_TIMEOUT: Duration = Duration::from_secs(25);
/// Longest accepted voice prompt, in bytes.
pub(crate) const VOICE_TURN_MAX_PROMPT_BYTES: usize = 32 * 1024;
/// Longest spoken reply kept in memory and sent back over the wire, in bytes.
pub(crate) const VOICE_TURN_MAX_OUTPUT_BYTES: usize = 16 * 1024;
/// Stderr kept for error messages, so a chatty failing agent cannot grow daemon RSS.
const VOICE_TURN_MAX_STDERR_BYTES: usize = 4 * 1024;
/// User-facing error when no supported voice agent exists on the host.
pub(crate) const NO_VOICE_TURN_AGENT: &str =
    "No supported voice turn agent (claude or codex) is installed on this host.";

/// Which agent answers the voice turn. The variant decides the argument list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VoiceTurnHarness {
    Claude,
    Codex,
    Custom,
}

/// A resolved voice turn command. The prompt is appended when the command is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VoiceTurnCmd {
    pub program: PathBuf,
    pub harness: VoiceTurnHarness,
    /// Arguments placed before the prompt for `VoiceTurnHarness::Custom`.
    pub custom_args: Vec<String>,
}

impl VoiceTurnCmd {
    pub(crate) fn custom(program: impl Into<PathBuf>, custom_args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            harness: VoiceTurnHarness::Custom,
            custom_args,
        }
    }

    fn args_for(&self, prompt: &str) -> Vec<String> {
        match self.harness {
            VoiceTurnHarness::Claude => build_claude_voice_args(prompt),
            VoiceTurnHarness::Codex => build_codex_voice_args(prompt),
            VoiceTurnHarness::Custom => {
                let mut args = self.custom_args.clone();
                args.push(prompt.to_string());
                args
            }
        }
    }
}

/// Full argv for one Claude voice turn: print-only, Haiku, no saved session, no tools.
pub(crate) fn build_claude_voice_args(prompt: &str) -> Vec<String> {
    vec![
        "--print".into(),
        "--model".into(),
        "haiku".into(),
        "--no-session-persistence".into(),
        "--tools".into(),
        String::new(),
        "--".into(),
        prompt.into(),
    ]
}

/// Full argv for one Codex voice turn: one-shot exec, never waits on a git repo, plain output.
pub(crate) fn build_codex_voice_args(prompt: &str) -> Vec<String> {
    vec![
        "exec".into(),
        "--skip-git-repo-check".into(),
        "--color".into(),
        "never".into(),
        prompt.into(),
    ]
}

/// Picks the voice turn harness for this host.
///
/// `MULTIBOT_VOICE_TURN_CMD` overrides everything (whitespace-separated program and args) for
/// deterministic tests and custom fast local commands. Otherwise `claude` wins over `codex`.
pub(crate) fn select_voice_turn_command(home: &Path) -> Option<VoiceTurnCmd> {
    let override_cmd = std::env::var("MULTIBOT_VOICE_TURN_CMD").ok();
    let path_var = std::env::var_os("PATH");
    select_voice_turn_command_in(home, override_cmd.as_deref(), path_var.as_deref())
}

fn select_voice_turn_command_in(
    home: &Path,
    override_cmd: Option<&str>,
    path_var: Option<&OsStr>,
) -> Option<VoiceTurnCmd> {
    if let Some(spec) = override_cmd.map(str::trim).filter(|spec| !spec.is_empty()) {
        let mut parts = spec.split_whitespace();
        let program = parts.next()?;
        return Some(VoiceTurnCmd::custom(
            program,
            parts.map(str::to_string).collect(),
        ));
    }
    if let Some(program) = resolve_voice_binary(home, path_var, "claude") {
        return Some(VoiceTurnCmd {
            program,
            harness: VoiceTurnHarness::Claude,
            custom_args: Vec::new(),
        });
    }
    if let Some(program) = resolve_voice_binary(home, path_var, "codex") {
        return Some(VoiceTurnCmd {
            program,
            harness: VoiceTurnHarness::Codex,
            custom_args: Vec::new(),
        });
    }
    None
}

fn resolve_voice_binary(home: &Path, path_var: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for dir in [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin"] {
        let candidate = home.join(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn validate_prompt(prompt: &str) -> Result<(), String> {
    if prompt.trim().is_empty() {
        return Err("Voice turn prompt is empty.".into());
    }
    if prompt.len() > VOICE_TURN_MAX_PROMPT_BYTES {
        return Err(format!(
            "Voice turn prompt is too long ({} bytes, max {VOICE_TURN_MAX_PROMPT_BYTES}).",
            prompt.len()
        ));
    }
    Ok(())
}

/// Shortens `text` to at most `max_bytes`, never splitting a UTF-8 character.
fn trim_to_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Trims, lossily decodes, and caps agent output for a bounded reply or error detail.
fn sanitize_output(raw: &[u8], max_bytes: usize) -> String {
    let text = String::from_utf8_lossy(raw);
    trim_to_boundary(text.trim(), max_bytes)
        .trim_end()
        .to_string()
}

/// Runs one isolated voice turn and returns its plain spoken reply.
pub(crate) async fn run_voice_turn(home: &Path, prompt: &str) -> Result<String, String> {
    validate_prompt(prompt)?;
    let cmd = select_voice_turn_command(home).ok_or_else(|| NO_VOICE_TURN_AGENT.to_string())?;
    run_voice_turn_with_command(&cmd, prompt, VOICE_TURN_TIMEOUT).await
}

async fn run_voice_turn_with_command(
    cmd: &VoiceTurnCmd,
    prompt: &str,
    timeout: Duration,
) -> Result<String, String> {
    match tokio::time::timeout(timeout, execute_voice_turn(cmd, prompt)).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "Voice turn timed out after {} seconds.",
            timeout.as_secs()
        )),
    }
}

async fn execute_voice_turn(cmd: &VoiceTurnCmd, prompt: &str) -> Result<String, String> {
    let mut command = tokio::process::Command::new(&cmd.program);
    command
        .args(cmd.args_for(prompt))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|err| {
        format!(
            "Failed to start voice turn agent {}: {err}",
            cmd.program.display()
        )
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (stdout, stderr) = tokio::join!(
        read_capped(stdout, VOICE_TURN_MAX_OUTPUT_BYTES),
        read_capped(stderr, VOICE_TURN_MAX_STDERR_BYTES)
    );
    let stdout = stdout.map_err(|err| format!("Failed to read voice turn output: {err}"))?;
    let stderr = stderr.map_err(|err| format!("Failed to read voice turn error output: {err}"))?;
    let status = child
        .wait()
        .await
        .map_err(|err| format!("Failed to wait for voice turn agent: {err}"))?;
    if !status.success() {
        let mut detail = sanitize_output(&stderr, VOICE_TURN_MAX_STDERR_BYTES);
        if detail.is_empty() {
            detail = sanitize_output(&stdout, VOICE_TURN_MAX_STDERR_BYTES);
        }
        if detail.is_empty() {
            return Err(format!("Voice turn agent exited with {status}."));
        }
        return Err(format!("Voice turn agent exited with {status}: {detail}"));
    }
    let reply = sanitize_output(&stdout, VOICE_TURN_MAX_OUTPUT_BYTES);
    if reply.is_empty() {
        return Err("Voice turn agent returned an empty reply.".into());
    }
    Ok(reply)
}

/// Reads at most `limit` bytes into memory and discards the rest so the child never blocks on a
/// full pipe. Keeps daemon RSS bounded even when an agent streams a huge transcript.
async fn read_capped<R: AsyncRead + Unpin>(
    reader: Option<R>,
    limit: usize,
) -> std::io::Result<Vec<u8>> {
    let Some(reader) = reader else {
        return Ok(Vec::new());
    };
    let mut buf = Vec::new();
    let mut limited = reader.take(limit as u64);
    limited.read_to_end(&mut buf).await?;
    let mut rest = limited.into_inner();
    tokio::io::copy(&mut rest, &mut tokio::io::sink()).await?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "multibot-voice-turn-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn validate_prompt_rejects_empty_and_oversized_prompts() {
        assert!(validate_prompt("   \n\t ").is_err());
        assert!(validate_prompt("").is_err());
        let oversized = "a".repeat(VOICE_TURN_MAX_PROMPT_BYTES + 1);
        let err = validate_prompt(&oversized).unwrap_err();
        assert!(err.contains("too long"), "{err}");
        let at_limit = "a".repeat(VOICE_TURN_MAX_PROMPT_BYTES);
        assert!(validate_prompt(&at_limit).is_ok());
        assert!(validate_prompt("Is option two ready?").is_ok());
    }

    #[test]
    fn claude_args_are_print_only_haiku_without_session_or_tools() {
        let args = build_claude_voice_args("hello there");
        let has_pair = |flag: &str, value: &str| {
            args.windows(2)
                .any(|pair| pair[0] == flag && pair[1] == value)
        };
        assert!(args.contains(&"--print".to_string()));
        assert!(has_pair("--model", "haiku"));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(has_pair("--tools", ""));
        assert_eq!(args.last().map(String::as_str), Some("hello there"));
        let separator = args
            .iter()
            .position(|arg| arg == "--")
            .expect("-- separator present");
        assert_eq!(
            args[separator - 2..=separator + 1],
            ["--tools", "", "--", "hello there"]
        );
    }

    #[test]
    fn claude_args_keep_the_prompt_after_the_separator_for_leading_dashes_and_spaces() {
        for prompt in ["--tools evil", "   spaced  ", "-x"] {
            let args = build_claude_voice_args(prompt);
            let separator = args
                .iter()
                .position(|arg| arg == "--")
                .expect("-- separator present");
            assert_eq!(
                args[separator - 2..=separator + 1][..3],
                ["--tools", "", "--"]
            );
            assert_eq!(args[separator + 1], prompt);
            assert_eq!(args.len(), separator + 2);
        }
    }

    #[test]
    fn codex_args_run_one_shot_without_git_check_or_color() {
        let args = build_codex_voice_args("hello there");
        assert_eq!(args.first().map(String::as_str), Some("exec"));
        assert!(args.contains(&"--skip-git-repo-check".to_string()));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--color" && pair[1] == "never"));
        assert_eq!(args.last().map(String::as_str), Some("hello there"));
    }

    #[test]
    fn override_command_wins_over_installed_agents() {
        let home = temp_home("override");
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::write(home.join(".local/bin/claude"), "fake").unwrap();
        let selected = select_voice_turn_command_in(
            &home,
            Some("  /usr/local/bin/fast-voice --flag  "),
            Some(std::ffi::OsStr::new("")),
        )
        .unwrap();
        assert_eq!(selected.program, PathBuf::from("/usr/local/bin/fast-voice"));
        assert_eq!(selected.harness, VoiceTurnHarness::Custom);
        assert_eq!(
            selected.args_for("ping"),
            vec!["--flag".to_string(), "ping".to_string()]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn prefers_claude_then_codex_then_none() {
        let home = temp_home("select");
        let no_path = std::ffi::OsStr::new("");
        assert!(select_voice_turn_command_in(&home, None, Some(no_path)).is_none());

        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        let codex = home.join(".local/bin/codex");
        std::fs::write(&codex, "fake").unwrap();
        let picked = select_voice_turn_command_in(&home, None, Some(no_path)).unwrap();
        assert_eq!(picked.harness, VoiceTurnHarness::Codex);
        assert_eq!(picked.program, codex);

        let claude = home.join(".local/bin/claude");
        std::fs::write(&claude, "fake").unwrap();
        let picked = select_voice_turn_command_in(&home, None, Some(no_path)).unwrap();
        assert_eq!(picked.harness, VoiceTurnHarness::Claude);
        assert_eq!(picked.program, claude);

        let path_bin = home.join("path-bin");
        std::fs::create_dir_all(&path_bin).unwrap();
        let on_path = path_bin.join("codex");
        std::fs::write(&on_path, "fake").unwrap();
        std::fs::remove_file(home.join(".local/bin/codex")).unwrap();
        std::fs::remove_file(&claude).unwrap();
        let picked =
            select_voice_turn_command_in(&home, None, Some(path_bin.as_os_str())).unwrap();
        assert_eq!(picked.harness, VoiceTurnHarness::Codex);
        assert_eq!(picked.program, on_path);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn output_truncation_keeps_utf8_boundaries_and_trims() {
        assert_eq!(trim_to_boundary("hello", 10), "hello");
        let text = "abécd";
        assert_eq!(trim_to_boundary(text, 3), "ab");
        assert_eq!(trim_to_boundary(text, 4), "abé");
        let cleaned = sanitize_output(b"  \n All set, option two is sent. \r\n", 1024);
        assert_eq!(cleaned, "All set, option two is sent.");
        let huge = format!("  {}  ", "é".repeat(VOICE_TURN_MAX_OUTPUT_BYTES));
        let capped = sanitize_output(huge.as_bytes(), VOICE_TURN_MAX_OUTPUT_BYTES);
        assert!(capped.len() <= VOICE_TURN_MAX_OUTPUT_BYTES);
        assert!(capped.is_char_boundary(capped.len()));
        assert!(!capped.ends_with(' '));
        assert!(capped.chars().all(|c| c == 'é'));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_voice_turn_with_command_succeeds_and_caps_output() {
        let cmd = VoiceTurnCmd::custom(
            "/bin/sh",
            vec![
                "-c".into(),
                "printf '  All set, option two is sent.  '".into(),
            ],
        );
        let reply = run_voice_turn_with_command(&cmd, "ignored", Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(reply, "All set, option two is sent.");

        let noisy = VoiceTurnCmd::custom(
            "/bin/sh",
            vec!["-c".into(), "yes 'voice turn output line' | head -c 200000".into()],
        );
        let reply = run_voice_turn_with_command(&noisy, "ignored", Duration::from_secs(5))
            .await
            .unwrap();
        assert!(reply.len() <= VOICE_TURN_MAX_OUTPUT_BYTES);
        assert!(!reply.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_voice_turn_with_command_reports_non_zero_exit() {
        let cmd = VoiceTurnCmd::custom(
            "/bin/sh",
            vec!["-c".into(), "printf 'model unavailable' >&2; exit 3".into()],
        );
        let err = run_voice_turn_with_command(&cmd, "ignored", Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(err.contains("model unavailable"), "{err}");
        assert!(err.contains("3"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_voice_turn_with_command_deadline_kills_child() {
        let cmd = VoiceTurnCmd::custom("/bin/sh", vec!["-c".into(), "sleep 5".into()]);
        let started = std::time::Instant::now();
        let err = run_voice_turn_with_command(&cmd, "ignored", Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test]
    async fn run_voice_turn_errors_when_no_agent_is_installed() {
        let home = temp_home("no-agent");
        let err = run_voice_turn_with_command(
            &VoiceTurnCmd {
                program: home.join("missing-agent"),
                harness: VoiceTurnHarness::Claude,
                custom_args: Vec::new(),
            },
            "hello",
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
        assert!(err.contains("Failed to start voice turn agent"), "{err}");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
