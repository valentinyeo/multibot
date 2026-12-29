use super::*;
use serde_json::json;

/// Tomorrow, so no window in these tests has reset yet.
fn future_secs() -> u64 {
    now_ms() / 1000 + 86_400
}

fn temp_home(label: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "multibot-usage-limits-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    home
}

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn left(windows: &[QuotaWindow]) -> Vec<(&str, f32)> {
    windows
        .iter()
        .map(|w| (w.label.as_str(), w.remaining_percent.round()))
        .collect()
}

/// The event Claude Code 2.1.357 sends, with other numbers.
fn claude_event(windows: Value) -> Value {
    json!({"type":"rate_limit_event", "rate_limit_info":{
        "status":"allowed", "resetsAt":future_secs(), "rateLimitType":"seven_day",
        "overageStatus":"rejected", "isUsingOverage":false, "unifiedWindows":windows}})
}

#[test]
fn agy_terminal_output_parses_behind_a_spinner_and_colors() {
    let raw = "\u{1b}[?25l\r⠋ Loading quota\r\u{1b}[2K\u{1b}[1mQuota:\u{1b}[0m\r\n\
        \r⠙ \u{1b}[32mGemini Models          Weekly Limit Remaining     95%   2027-01-02 23:56 CET\r\n\
        Gemini Models          Five Hour Limit Remaining  93%   2026-12-29 14:46 CET\r\n\
        Claude and GPT models  Weekly Limit Remaining     100%\r\n\
        Claude and GPT models  Five Hour Limit Remaining  100%\r\n";
    let pools = parse_agy_usage(raw).unwrap();
    assert_eq!(pools.len(), 2);
    assert_eq!(pools[0].0, "Gemini Models");
    assert_eq!(left(&pools[0].1), [("5-hour", 93.0), ("Weekly", 95.0)]);
    assert_eq!(
        pools[0].1[0].resets_text.as_deref(),
        Some("2026-12-29 14:46 CET")
    );
    assert_eq!(pools[1].0, "Claude and GPT models");
    assert_eq!(left(&pools[1].1), [("5-hour", 100.0), ("Weekly", 100.0)]);
    assert_eq!(pools[1].1[0].resets_text, None);
}

#[test]
fn agy_piped_output_parses_tabs_and_reset_times() {
    let raw = "Gemini Models\tWeekly Limit Remaining\t95%\t2027-01-02T22:56:01Z\n\
        Gemini Models\tFive Hour Limit Remaining\t93%\t2026-12-29T13:46:25Z\n\
        Claude and GPT models\tWeekly Limit Remaining\t100%\t\n\
        Claude and GPT models\tMonthly Limit Remaining\t40%\t\n";
    let pools = parse_agy_usage(raw).unwrap();
    assert_eq!(left(&pools[0].1), [("5-hour", 93.0), ("Weekly", 95.0)]);
    assert_eq!(pools[0].1[1].resets_at_ms, Some(1_798_930_561_000));
    assert_eq!(pools[0].1[1].resets_text, None);
    assert_eq!(pools[1].0, "Claude and GPT models");
    assert_eq!(left(&pools[1].1), [("Weekly", 100.0), ("Monthly", 40.0)]);
    assert_eq!(parse_agy_usage("Error: not signed in\n"), None);
}

#[test]
fn a_failed_agy_run_keeps_the_last_numbers_and_says_so() {
    let mut cache = UsageLimitsCache::default();
    let found = |agy| Found {
        agy,
        codex: Vec::new(),
        claude: Vec::new(),
    };
    let mut read = blank(AgentKind::Antigravity, "Gemini Models", "agy usage");
    read.windows = vec![QuotaWindow::from_used(
        "Weekly",
        QuotaWindowKind::Weekly,
        5.0,
        None,
    )];
    read.updated_at_ms = 7;
    found(AgyReading::Read(vec![read.clone()])).apply(&mut cache, 10);
    found(AgyReading::Failed).apply(&mut cache, 20);
    assert_eq!(cache.snapshots.len(), 1);
    assert_eq!(cache.snapshots[0].windows, read.windows);
    assert_eq!(cache.snapshots[0].updated_at_ms, 7);
    assert!(cache.snapshots[0].error.is_some());

    found(AgyReading::Read(vec![read])).apply(&mut cache, 30);
    assert_eq!(cache.snapshots[0].error, None);
    found(AgyReading::NotInstalled).apply(&mut cache, 40);
    assert!(cache.snapshots.is_empty());
}

fn codex_line(at: &str, limits: Value) -> String {
    let payload = json!({"type":"token_count", "info":null, "rate_limits":limits});
    json!({"timestamp":at, "type":"event_msg", "payload":payload}).to_string()
}

fn codex_limits(used: f64, resets_at: u64) -> Value {
    json!({"limit_id":"codex", "limit_name":null, "plan_type":"plus",
        "primary":{"used_percent":used, "window_minutes":300, "resets_at":resets_at},
        "secondary":{"used_percent":4.0, "window_minutes":10080, "resets_at":resets_at}})
}

#[test]
fn codex_reads_the_newest_limits_from_the_end_of_large_rollouts() {
    let home = temp_home("codex");
    let day = home.join(".codex/sessions/2026/12/29");
    let resets = future_secs();
    // Everything before the last 64 KB is out of reach, and the cut lands inside this line.
    let filler = "x".repeat(TAIL_BYTES as usize);
    let rollout = [
        json!({ "filler": filler }).to_string(),
        codex_line("2026-12-29T10:00:00Z", codex_limits(50.0, resets)),
        codex_line("2026-12-29T11:00:00Z", codex_limits(7.0, resets)),
        codex_line("2026-12-29T12:00:00Z", Value::Null),
        "{ half a line".into(),
    ];
    write(day.join("rollout-a.jsonl"), &rollout.join("\n"));
    let older = codex_line("2026-12-28T11:00:00Z", codex_limits(90.0, resets));
    write(
        home.join(".codex/sessions/2026/12/28/rollout-b.jsonl"),
        &older,
    );
    write(
        home.join(".codex/auth.json"),
        r#"{"tokens":{"access_token":"SECRET-A","refresh_token":"SECRET-R","account_id":"acct-1"}}"#,
    );

    let found = read_codex(&home);
    assert_eq!(found.len(), 1);
    assert_eq!(
        left(&found[0].windows),
        [("5-hour", 93.0), ("Weekly", 96.0)]
    );
    assert_eq!(found[0].windows[0].resets_at_ms, Some(resets * 1000));
    assert_eq!(found[0].plan_label.as_deref(), Some("plus"));
    assert_eq!(found[0].updated_at_ms, 1_798_542_000_000);
    assert_eq!(
        found[0].account_key,
        account_key(AgentKind::Codex, " ACCT-1 ")
    );
    let wire = serde_json::to_string(&found).unwrap();
    assert!(!wire.contains("SECRET") && !wire.contains("acct-1"));
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn codex_keeps_separately_limited_models_apart() {
    let mut extra = codex_limits(30.0, future_secs());
    extra["limit_id"] = "codex_spark".into();
    extra["limit_name"] = "Codex Spark".into();
    let tail = [
        codex_line("2026-12-29T10:00:00Z", codex_limits(7.0, future_secs())),
        codex_line("2026-12-29T11:00:00Z", extra),
    ]
    .join("\n");
    let mut pools = BTreeMap::new();
    parse_codex_rate_limits(&tail, &mut pools);
    assert_eq!(left(&pools["Codex"].windows)[0], ("5-hour", 93.0));
    assert_eq!(left(&pools["Codex Spark"].windows)[0], ("5-hour", 70.0));
}

#[test]
fn claude_events_are_saved_and_merged_window_by_window() {
    let home = temp_home("claude");
    write(
        home.join(".claude.json"),
        r#"{"projects":{"/x":{}},"oauthAccount":{"accountUuid":"uuid-1","emailAddress":"a@example.com","planDisplayName":"Max"}}"#,
    );
    let resets = future_secs();
    let five_hour = json!({"five_hour":{"utilization":0.4, "resetsAt":resets}});
    let weekly = json!({"seven_day":{"utilization":0.18, "resetsAt":resets, "status":"allowed"}});
    record_claude_event(&home, &claude_event(five_hour));
    record_claude_event(&home, &claude_event(weekly));

    let saved = load_cache(&home).snapshots;
    assert_eq!(saved.len(), 1);
    assert_eq!(
        left(&saved[0].windows),
        [("5-hour", 60.0), ("Weekly", 82.0)]
    );
    // The 5-hour number is older than the snapshot, and says so.
    assert!(saved[0].windows[0].read_at_ms.unwrap() <= saved[0].updated_at_ms);
    assert_eq!(saved[0].windows[1].read_at_ms, None);
    assert_eq!(saved[0].plan_label.as_deref(), Some("Max"));
    let raw = std::fs::read_to_string(state_path(&home, CACHE_FILE)).unwrap();
    assert!(!raw.contains("uuid-1") && !raw.contains("example.com"));

    // Another account starts its own row instead of mixing its numbers in.
    write(
        home.join(".claude.json"),
        r#"{"oauthAccount":{"accountUuid":"uuid-2"}}"#,
    );
    let weekly = json!({"seven_day":{"utilization":0.9, "resetsAt":resets}});
    record_claude_event(&home, &claude_event(weekly));
    let saved = load_cache(&home).snapshots;
    assert_eq!(saved.len(), 2);
    assert_eq!(left(&saved[1].windows), [("Weekly", 10.0)]);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn claude_events_without_a_utilization_record_nothing() {
    let home = temp_home("claude-empty");
    record_claude_event(&home, &claude_event(json!({})));
    record_claude_event(&home, &json!({"type":"rate_limit_event"}));
    assert!(!state_path(&home, CACHE_FILE).exists());

    let mut warning = claude_event(json!({}));
    warning["rate_limit_info"]["utilization"] = json!(0.75);
    assert_eq!(left(&parse_claude_windows(&warning)), [("Weekly", 25.0)]);
    let opus = claude_event(json!({"seven_day_opus":{"utilization":0.5}}));
    assert_eq!(left(&parse_claude_windows(&opus)), [("Weekly opus", 50.0)]);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn claude_transcripts_fill_in_until_the_first_live_event() {
    let home = temp_home("claude-transcript");
    let mut event =
        claude_event(json!({"five_hour":{"utilization":0.2, "resetsAt":future_secs()}}));
    event["written_at"] = "2026-12-29T11:38:59.509Z".into();
    write(
        home.join(".claude/projects/-x/session.jsonl"),
        &format!("{{\"type\":\"user\"}}\n{event}\n"),
    );
    let found = collect(&home, None, false);
    let claude: Vec<_> = found
        .iter()
        .filter(|s| s.agent == AgentKind::Claude)
        .collect();
    assert_eq!(claude.len(), 1);
    assert_eq!(left(&claude[0].windows), [("5-hour", 80.0)]);
    assert_eq!(claude[0].updated_at_ms, 1_798_544_339_509);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_probe_never_drops_what_claude_reported_meanwhile() {
    let home = temp_home("race");
    let found = Found {
        agy: AgyReading::NotInstalled,
        codex: vec![blank(AgentKind::Codex, "Codex", "test")],
        claude: vec![blank(AgentKind::Claude, "Claude", "old transcript")],
    };
    let weekly = json!({"seven_day":{"utilization":0.1, "resetsAt":future_secs()}});
    record_claude_event(&home, &claude_event(weekly));
    let cache = update_cache(&home, |cache| found.apply(cache, 5)).unwrap();
    assert_eq!(cache.snapshots.len(), 2);
    assert_eq!(left(&cache.snapshots[0].windows), [("Weekly", 90.0)]);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_reading_from_before_the_reset_shows_as_full() {
    let mut quota = blank(AgentKind::Codex, "Codex", "test");
    quota.windows = vec![
        QuotaWindow::from_used("5-hour", QuotaWindowKind::FiveHour, 80.0, Some(1_000)),
        QuotaWindow::from_used("Weekly", QuotaWindowKind::Weekly, 30.0, Some(9_000)),
    ];
    let shown = as_of(vec![quota], 5_000);
    assert_eq!(
        left(&shown[0].windows),
        [("5-hour", 100.0), ("Weekly", 70.0)]
    );
    let table = format_table(&shown);
    assert!(table.contains("100% left  Reset since the last reading"));
    assert!(table.contains(" 70% left  resets "));
}

#[test]
fn an_antigravity_account_is_named_only_when_there_is_exactly_one() {
    let home = temp_home("agy-account");
    let file = home.join(".gemini/antigravity-cli/cache/default_cloud_project_ids.json");
    assert_eq!(agy_account(&home), None);
    write(file.clone(), r#"{"a@example.com":"project-1"}"#);
    assert_eq!(
        agy_account(&home),
        account_key(AgentKind::Antigravity, "a@example.com")
    );
    write(file, r#"{"a@example.com":"p1","b@example.com":"p2"}"#);
    assert_eq!(agy_account(&home), None);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn agents_see_the_limits_only_after_opting_in() {
    let home = temp_home("gate");
    assert!(!agents_allowed(&home, None));
    assert!(!agents_allowed(&home, Some(OsStr::new("0"))));
    assert!(agents_allowed(&home, Some(OsStr::new("1"))));

    set_agent_visibility(&home, false);
    assert!(!state_path(&home, CONFIG_FILE).exists());
    set_agent_visibility(&home, true);
    assert!(agents_allowed(&home, None));
    set_agent_visibility(&home, false);
    assert!(!agents_allowed(&home, None));
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn collect_runs_agy_once_per_minute_unless_refreshed() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("collect");
    let bin = home.join("bin");
    let agy = bin.join("agy");
    write(
        agy.clone(),
        "#!/bin/sh\necho run >> \"$(dirname \"$0\")/runs\"\n\
         printf 'Gemini Models\\tWeekly Limit Remaining\\t95%%\\t\\n'\n",
    );
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runs = || {
        std::fs::read_to_string(bin.join("runs"))
            .unwrap()
            .lines()
            .count()
    };

    for expected in [1, 1] {
        let found = collect(&home, Some(bin.as_os_str()), false);
        assert_eq!(found.len(), 1);
        assert_eq!(left(&found[0].windows), [("Weekly", 95.0)]);
        assert_eq!(runs(), expected);
    }
    // A refresh asks again even though the cache is seconds old.
    std::thread::sleep(Duration::from_millis(5));
    collect(&home, Some(bin.as_os_str()), true);
    assert_eq!(runs(), 2);
    std::fs::remove_dir_all(home).unwrap();
}
