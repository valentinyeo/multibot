use super::*;
#[cfg(unix)]
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "multibotd-feedback-{tag}-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn request(summary: &str, detail: Option<&str>) -> FeedbackRequest {
    FeedbackRequest {
        summary: summary.to_string(),
        detail: detail.map(str::to_string),
        board: DEFAULT_BOARD.to_string(),
    }
}

fn bare_env(home: &Path) -> FeedbackEnv {
    FeedbackEnv {
        home: home.to_path_buf(),
        hostname: "test-host".into(),
        version: "0.1.0-test".into(),
        session_id: Some("session-abc".into()),
        hypertask: None,
        token: None,
    }
}

fn read_log(home: &Path) -> Vec<Value> {
    std::fs::read_to_string(feedback_log(home))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// A stub CLI that records its argv and answers with a created ticket.
#[cfg(unix)]
fn stub_hypertask(home: &Path, stdout: &str) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("hypertask-stub");
    let log = home.join("hypertask-argv.log");
    let mut script = String::from("#!/bin/sh\n");
    script.push_str("printf '%s\\n' \"$*\" >> ");
    script.push_str(&format!("{}\n", log.display()));
    script.push_str("if [ -n \"$HYPERTASKS_JWT_TOKEN\" ]; then printf 'TOKEN %s\\n' \"$HYPERTASKS_JWT_TOKEN\" >> ");
    script.push_str(&format!("{}\n", log.display()));
    script.push_str("fi\n");
    script.push_str(&format!("printf '%s\\n' '{stdout}'\n"));
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

#[test]
fn feedback_writes_one_jsonl_entry_and_rejects_an_empty_summary() {
    assert!(
        parse_args(&[]).unwrap().is_none(),
        "bare feedback prints usage"
    );
    assert!(parse_args(&["  ".into()]).is_err());
    assert!(parse_args(&["--detail".into()]).is_err());
    assert!(parse_args(&["a".into(), "--board".into(), "not-a-number".into()]).is_err());
    let too_long = "x".repeat(MAX_SUMMARY_CHARS + 1);
    assert!(parse_args(&[too_long]).is_err());

    let home = temp_home("record");
    let env = bare_env(&home);
    let outcome = run(&request("Rename did not stick", Some("it reverted")), &env).unwrap();
    assert!(
        outcome
            .message
            .contains(&feedback_log(&home).display().to_string()),
        "{outcome:?}"
    );
    assert!(
        outcome
            .message
            .contains("no Hypertask board token on this host")
    );
    let entries = read_log(&home);
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry["summary"], "Rename did not stick");
    assert_eq!(entry["detail"], "it reverted");
    assert_eq!(entry["hostname"], "test-host");
    assert_eq!(entry["session_id"], "session-abc");
    assert_eq!(entry["version"], "0.1.0-test");
    assert_eq!(entry["board"], DEFAULT_BOARD);
    assert!(entry["timestamp"].as_str().unwrap().ends_with('Z'));

    // A second report appends rather than overwriting.
    run(&request("Second report", None), &env).unwrap();
    let entries = read_log(&home);
    assert_eq!(entries.len(), 2);
    assert!(entries[1]["detail"].is_null());
    // The log is private to the user who wrote it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(feedback_log(&home))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn feedback_files_the_ticket_and_posts_the_detail_without_leaking_the_token() {
    let home = temp_home("board");
    let token = "eyJhbGciOiJIUzI1NiJ9.secret-board-token.value";
    let (bin, argv_log) = stub_hypertask(
        &home,
        r#"{"success":true,"task":{"id":104951,"ticketNumber":"MBRU-241","uniqueIndex":241}}"#,
    );
    let env = FeedbackEnv {
        hypertask: Some(bin),
        token: Some(token.to_string()),
        ..bare_env(&home)
    };
    let outcome = run(
        &request(
            "Dissolve kept a live Claude process",
            Some("SIGTERM was never sent"),
        ),
        &env,
    )
    .unwrap();
    assert_eq!(
        outcome.message,
        "https://app.hypertask.ai/detail/project-14063/241"
    );

    let argv = std::fs::read_to_string(&argv_log).unwrap();
    let create = argv
        .lines()
        .find(|line| line.starts_with("--json task create"))
        .expect("task create must run with --json before it");
    assert!(create.contains("--project 14063"), "{create}");
    assert!(create.contains("--section Todo"), "{create}");
    assert!(create.contains("--title Dissolve kept a live Claude process"));
    assert!(create.contains("<p>Problem:"), "{create}");
    for section in ["Fix:", "Decision:", "Done when:", "Risk:"] {
        assert!(create.contains(section), "missing {section}: {create}");
    }
    // The token travels in the environment, never in a command line.
    for line in argv.lines().filter(|line| line.starts_with("--json")) {
        assert!(
            !line.contains(token),
            "the token must never reach argv: {line}"
        );
    }
    assert!(
        argv.lines().any(|line| line == format!("TOKEN {token}")),
        "the stub must have received HYPERTASKS_JWT_TOKEN"
    );
    let comment = argv
        .lines()
        .find(|line| line.starts_with("comment add"))
        .expect("the detail must be posted as a comment");
    assert!(comment.contains("MBRU-241"), "{comment}");
    assert!(comment.contains("SIGTERM was never sent"), "{comment}");
    assert!(comment.contains("test-host"), "{comment}");
    // Nothing we print can carry the token either.
    let recorded = std::fs::read_to_string(feedback_log(&home)).unwrap();
    assert!(!recorded.contains(token));
    assert!(!outcome.message.contains(token));
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn feedback_still_records_when_the_board_filing_fails() {
    let home = temp_home("board-fail");
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("hypertask-fail");
    let mut file = std::fs::File::create(&bin).unwrap();
    writeln!(file, "#!/bin/sh\necho 'auth expired' >&2\nexit 3").unwrap();
    drop(file);
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = FeedbackEnv {
        hypertask: Some(bin),
        token: Some("secret".into()),
        ..bare_env(&home)
    };
    let outcome = run(&request("Board is down", None), &env).unwrap();
    assert!(
        outcome.message.contains("board filing failed"),
        "{outcome:?}"
    );
    assert!(
        outcome
            .message
            .contains(&feedback_log(&home).display().to_string())
    );
    assert!(!outcome.message.contains("secret"));
    assert_eq!(read_log(&home).len(), 1);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn feedback_descriptions_keep_every_sentence_at_twelve_words_or_fewer() {
    let home = temp_home("sentence");
    let env = bare_env(&home);
    let long = "The rename interception silently skipped one harness and the chat kept its old title everywhere on disk";
    let entry = json!({"session_id": "s1"});
    let html = description_html(&request(long, None), &entry, &env);
    for paragraph in html.split("</p>") {
        let text = paragraph.replace("<p>", "");
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        for sentence in super::split_sentences(text) {
            let words = sentence.split_whitespace().count();
            assert!(words <= MAX_SENTENCE_WORDS, "{words} words in {sentence:?}");
        }
    }
    let detail = detail_comment(long, &entry, &env);
    assert!(detail.contains("Detail:"));
    assert!(!detail.contains('<') || detail.contains("<p>"));
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn feedback_files_the_ticket_from_the_real_version_0_2_68_response() {
    let home = temp_home("board-real");
    let (bin, argv_log) = stub_hypertask(
        &home,
        r#"{"success":true,"task":{"id":104962,"ticketNumber":"MBRU-245"},"link":{"url":"https://app.hypertask.ai/detail/project-14063/245"}}"#,
    );
    let env = FeedbackEnv {
        hypertask: Some(bin),
        token: Some("board-token".into()),
        ..bare_env(&home)
    };
    let outcome = run(
        &request(
            "Detached Antigravity workers were missing",
            Some("systemd-run workers never showed"),
        ),
        &env,
    )
    .unwrap();
    assert_eq!(
        outcome.message,
        "https://app.hypertask.ai/detail/project-14063/245"
    );
    let argv = std::fs::read_to_string(&argv_log).unwrap();
    assert!(
        argv.lines()
            .any(|line| line.starts_with("comment add MBRU-245 ")),
        "the detail must be posted against the ticket number: {argv}"
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn ticket_index_and_key_are_read_from_the_real_response_shapes() {
    for shape in [
        json!({"ticket": {"key": "MBRU-231", "index": 3954}}),
        json!({"index": 3954, "key": "MBRU-231"}),
        json!({"task": {"properties": {"index": 3954}, "identifier": "MBRU-231"}}),
        json!([{"board_index": 3954, "ticket_key": "MBRU-231"}]),
        // The real response shape: the board index is `uniqueIndex`, and the internal task
        // id is a different, much larger number that must never build the URL.
        json!({"success": true, "task": {"id": 104951, "ticketNumber": "MBRU-241", "uniqueIndex": 241}}),
        // `hypertask 0.2.68` sends no numeric index at all.
        json!({"success": true, "task": {"id": 104962, "ticketNumber": "MBRU-245"}, "link": {"url": "https://app.hypertask.ai/detail/project-14063/245"}}),
    ] {
        let real = shape.get("success").is_some();
        let expected_index = match shape.get("link") {
            Some(_) => 245,
            None if real => 241,
            None => 3954,
        };
        let expected_key = match shape.get("link") {
            Some(_) => "MBRU-245",
            None if real => "MBRU-241",
            None => "MBRU-231",
        };
        assert_eq!(find_ticket_index(&shape), Some(expected_index), "{shape}");
        assert_eq!(
            find_ticket_key(&shape).as_deref(),
            Some(expected_key),
            "{shape}"
        );
    }
    assert_eq!(find_ticket_index(&json!({"ok": true})), None);
    // The detail link alone carries the board number when the key is missing.
    assert_eq!(
        find_ticket_index(
            &json!({"link": {"url": "https://app.hypertask.ai/detail/project-14063/245"}})
        ),
        Some(245)
    );
    assert_eq!(
        find_ticket_index(&json!({"ticketNumber": "MBRU-245"})),
        Some(245)
    );
    assert!(!looks_like_ticket_key("not a key"));
    assert!(looks_like_ticket_key("MBRU-232"));
}

#[test]
fn the_hypertask_binary_override_is_honoured_only_when_it_exists() {
    let home = temp_home("binary");
    let missing = home.join("nope");
    // SAFETY: the test binary sets and clears one variable around this single check.
    unsafe { std::env::set_var("MULTIBOT_HYPERTASK_BIN", &missing) };
    assert_eq!(find_hypertask(), None);
    let bin = home.join("hypertask-stub");
    std::fs::write(&bin, "stub").unwrap();
    unsafe { std::env::set_var("MULTIBOT_HYPERTASK_BIN", &bin) };
    assert_eq!(find_hypertask().as_deref(), Some(bin.as_path()));
    unsafe { std::env::remove_var("MULTIBOT_HYPERTASK_BIN") };
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn the_token_comes_from_the_first_place_that_has_one() {
    let home = temp_home("token");
    let token_file = home.join("explicit-token");
    std::fs::write(&token_file, "from-file\n").unwrap();
    // SAFETY: these names are set and cleared inside this one serial check.
    unsafe {
        std::env::set_var("MULTIBOT_FEEDBACK_TOKEN_FILE", &token_file);
        std::env::set_var("HYPERTASKS_JWT_TOKEN", "from-env");
    }
    assert_eq!(read_board_token(&home).as_deref(), Some("from-file"));
    unsafe { std::env::remove_var("MULTIBOT_FEEDBACK_TOKEN_FILE") };
    assert_eq!(read_board_token(&home).as_deref(), Some("from-env"));
    unsafe { std::env::remove_var("HYPERTASKS_JWT_TOKEN") };
    assert_eq!(read_board_token(&home), None);
    let agent_token = home.join(TOKEN_FILES[0]);
    std::fs::create_dir_all(agent_token.parent().unwrap()).unwrap();
    std::fs::write(&agent_token, "agent-token").unwrap();
    assert_eq!(read_board_token(&home).as_deref(), Some("agent-token"));
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn html_in_a_summary_is_escaped_so_it_cannot_break_the_description() {
    let home = temp_home("escape");
    let env = bare_env(&home);
    let entry = json!({"session_id": "s1"});
    let html = description_html(&request("tags <script> and \"quotes\"", None), &entry, &env);
    assert!(!html.contains("<script>"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
    std::fs::remove_dir_all(home).unwrap();
}
