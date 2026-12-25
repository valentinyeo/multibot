use super::*;
use crate::providers::now_ms;
use serde_json::json;

const CHILD: &str = "de8c272f-996c-4d17-a8eb-317b4978a5f0";

struct Fixture {
    home: PathBuf,
    session: SessionSummary,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

impl Fixture {
    fn new(name: &str, agent: AgentKind, relative_source: &str) -> Self {
        let home = std::env::temp_dir().join(format!(
            "multibotd-native-subagents-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        let source = home.join(relative_source);
        write_rows(&source, &[]);
        let session = SessionSummary {
            id: format!("native-{name}"),
            agent,
            source_path: source.to_string_lossy().into_owned(),
            cwd: Some("/repo".into()),
            working: true,
            ..Default::default()
        };
        Self { home, session }
    }

    fn claude(name: &str) -> Self {
        Self::new(
            name,
            AgentKind::Claude,
            &format!(".claude/projects/-repo/native-{name}.jsonl"),
        )
    }

    fn antigravity(name: &str) -> Self {
        Self::new(
            name,
            AgentKind::Antigravity,
            ".gemini/antigravity-cli/brain/6a127764-6968-4554-a487-4f3ddafe62bf/.system_generated/logs/transcript.jsonl",
        )
    }

    fn claude_child(&self, id: &str, meta: Value, rows: &[Value]) {
        let dir = Path::new(&self.session.source_path)
            .with_extension("")
            .join("subagents");
        write_rows(&dir.join(format!("agent-{id}.jsonl")), rows);
        fs::write(dir.join(format!("agent-{id}.meta.json")), meta.to_string()).unwrap();
    }

    fn antigravity_parent(&self, rows: &[Value]) {
        write_rows(Path::new(&self.session.source_path), rows);
    }

    fn antigravity_child(&self, rows: &[Value]) {
        let brain = Path::new(&self.session.source_path)
            .ancestors()
            .nth(4)
            .unwrap();
        write_rows(
            &brain
                .join(CHILD)
                .join(".system_generated/logs/transcript.jsonl"),
            rows,
        );
    }

    fn populate(&self) -> Vec<SubworkerInfo> {
        let mut sessions = [self.session.clone()];
        crate::subworkers::populate(
            &self.home,
            &mut sessions,
            &MetadataStore::default(),
            &HashMap::new(),
        );
        let [session] = sessions;
        session.subworkers
    }

    fn at(&self, now_ms: i64) -> Vec<SubworkerInfo> {
        let mut session = self.session.clone();
        append_active_native_subagents(
            &self.home,
            &MetadataStore::default(),
            &HashMap::new(),
            &mut session,
            now_ms,
        );
        session.subworkers
    }
}

fn write_rows(path: &Path, rows: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body: String = rows.iter().map(|row| format!("{row}\n")).collect();
    fs::write(path, body).unwrap();
}

fn labels(workers: &[SubworkerInfo]) -> Vec<&str> {
    workers.iter().map(|worker| worker.label.as_str()).collect()
}

fn prompt() -> Value {
    json!({"type":"user","message":{"role":"user","content":"Audit the parser"}})
}

fn assistant(stop_reason: &str, block: &str) -> Value {
    json!({"type":"assistant","message":{"role":"assistant","stop_reason":stop_reason,"content":[{"type":block}]}})
}

fn running() -> Vec<Value> {
    vec![prompt(), assistant("tool_use", "tool_use")]
}

fn finished() -> Vec<Value> {
    vec![prompt(), assistant("end_turn", "text")]
}

fn calls(step: i64, calls: Value) -> Value {
    json!({"step_index":step,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":calls})
}

fn invoke(role: &str) -> Value {
    json!({"name":"invoke_subagent","args":{"Role":role,"TypeName":"research","Prompt":"Audit"}})
}

fn launched(step: i64, created_at: &str) -> Value {
    json!({"step_index":step,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":created_at,
        "content":format!("Created At: x\nCompleted At: y\nCreated the following subagent:\n{{\n  \"conversationId\":  \"{CHILD}\",\n  \"workspaceUris\":  []\n}}")})
}

fn system_message(step: i64, body: &str) -> Value {
    json!({"step_index":step,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE",
        "content":format!("<SYSTEM_MESSAGE>\n[Message] timestamp=x {body}")})
}

fn child_running() -> Value {
    calls(3, json!([{"name":"run_command","args":{}}]))
}

const LAUNCHED_AT: &str = "2026-12-04T00:33:02Z";

#[test]
fn claude_running_subagent_surfaces_with_its_description() {
    let fixture = Fixture::claude("active");
    fixture.claude_child(
        "abc",
        json!({"agentType":"general-purpose","description":"MBRU-533 parser audit"}),
        &running(),
    );
    let workers = fixture.populate();
    assert_eq!(labels(&workers), ["MBRU-533 parser audit"]);
    assert_eq!(workers[0].pid, 0);
    assert_eq!(workers[0].runtime.as_deref(), Some("claude"));
    assert_eq!(workers[0].ticket.as_deref(), Some("MBRU-533"));
    assert_eq!(workers[0].cwd.as_deref(), Some("/repo"));
    assert_eq!(
        fixture.populate(),
        workers,
        "an unchanged agent must not push an update"
    );
}

#[test]
fn claude_subagent_without_details_gets_a_plain_label() {
    let fixture = Fixture::claude("plain");
    fixture.claude_child("abc", json!({}), &[prompt()]);
    assert_eq!(labels(&fixture.populate()), ["Claude subagent"]);
}

#[test]
fn claude_finished_subagents_are_not_listed() {
    let fixture = Fixture::claude("finished");
    let hook = json!({"type":"attachment","attachment":{"type":"hook_success"}});
    fixture.claude_child("answered", json!({}), &finished());
    let mut hooked = finished();
    hooked.push(hook.clone());
    fixture.claude_child("hooked", json!({}), &hooked);
    // A stopped agent leaves no final answer; only the flag says it ended.
    fixture.claude_child("stopped", json!({"finished":true}), &[prompt(), hook]);
    assert!(fixture.populate().is_empty());
}

#[test]
fn claude_subagent_quiet_for_over_90_seconds_is_not_listed() {
    let fixture = Fixture::claude("stale");
    fixture.claude_child("abc", json!({}), &running());
    let now = now_ms();
    assert_eq!(fixture.at(now).len(), 1);
    assert!(fixture.at(now + CLAUDE_FRESH_MS + 5_000).is_empty());
}

#[test]
fn claude_background_subagent_needs_a_working_or_live_parent() {
    let mut fixture = Fixture::claude("held-open");
    fixture.claude_child("abc", json!({}), &running());
    fixture.session.working = false;
    assert!(fixture.populate().is_empty());

    // A chat this daemon hosts, between turns.
    let active = HashMap::from([(fixture.session.id.clone(), 4_000_000)]);
    let mut hosted = fixture.session.clone();
    append_active_native_subagents(
        &fixture.home,
        &MetadataStore::default(),
        &active,
        &mut hosted,
        now_ms(),
    );
    assert_eq!(hosted.subworkers.len(), 1);

    #[cfg(target_os = "linux")]
    {
        let mut fixture = Fixture::claude("held-open-live");
        fixture.claude_child("abc", json!({}), &running());
        fixture.session.working = false;
        let pid = std::process::id();
        let sessions = fixture.home.join(".claude/sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join(format!("{pid}.json")),
            json!({"pid":pid,"sessionId":fixture.session.id,"kind":"interactive"}).to_string(),
        )
        .unwrap();
        assert_eq!(fixture.populate().len(), 1);
    }
}

#[test]
fn many_finished_claude_subagents_do_not_hide_a_running_one() {
    let fixture = Fixture::claude("crowded");
    for index in 0..100 {
        fixture.claude_child(&format!("old-{index}"), json!({}), &running());
    }
    let dir = Path::new(&fixture.session.source_path)
        .with_extension("")
        .join("subagents");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for entry in fs::read_dir(dir).unwrap().flatten() {
        fs::File::options()
            .write(true)
            .open(entry.path())
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    fixture.claude_child("live", json!({"description":"Live one"}), &running());
    assert_eq!(labels(&fixture.populate()), ["Live one"]);
}

#[test]
fn antigravity_subagent_surfaces_until_it_reports_back() {
    let fixture = Fixture::antigravity("report");
    // The launch is the second call, so its result sits two steps after the response.
    let mut rows = vec![
        calls(
            10,
            json!([{"name":"run_command","args":{}}, invoke("Docs Auditor MBRU-533")]),
        ),
        json!({"step_index":11,"source":"MODEL","type":"GENERIC","content":"no subagent here"}),
        launched(12, LAUNCHED_AT),
    ];
    fixture.antigravity_parent(&rows);
    fixture.antigravity_child(&[child_running()]);
    let workers = fixture.populate();
    assert_eq!(labels(&workers), ["Docs Auditor MBRU-533"]);
    assert_eq!(workers[0].pid, 0);
    assert_eq!(workers[0].runtime.as_deref(), Some("agy"));
    assert_eq!(workers[0].ticket.as_deref(), Some("MBRU-533"));
    assert_eq!(workers[0].started_at_ms, parse_iso_ms(LAUNCHED_AT));
    assert_eq!(fixture.populate(), workers);

    rows.push(system_message(
        13,
        &format!("sender={CHILD} content=Report"),
    ));
    fixture.antigravity_parent(&rows);
    assert!(fixture.populate().is_empty());

    rows.push(calls(
        14,
        json!([{"name":"send_message","args":{"Recipient":CHILD,"Message":"Go on"}}]),
    ));
    fixture.antigravity_parent(&rows);
    assert_eq!(fixture.populate().len(), 1);

    rows.push(system_message(
        15,
        &format!("sender=system content=Subagent {CHILD} has gone idle."),
    ));
    fixture.antigravity_parent(&rows);
    assert!(fixture.populate().is_empty());
}

#[test]
fn antigravity_kill_removes_the_child_in_both_argument_encodings() {
    let fixture = Fixture::antigravity("kill");
    fixture.antigravity_child(&[child_running()]);
    // The compact log JSON-encodes each argument a second time.
    let compact = json!({"name":"invoke_subagent","args":{"Role":"\"Docs Auditor\""}});
    let rows = [calls(10, json!([compact])), launched(11, LAUNCHED_AT)];
    fixture.antigravity_parent(&rows);
    assert_eq!(labels(&fixture.populate()), ["Docs Auditor"]);
    for args in [
        json!({"Action":"kill","ConversationIds":[CHILD]}),
        json!({"Action":"\"kill\"","ConversationIds":format!("[\"{CHILD}\"]")}),
        json!({"Action":"kill_all"}),
        json!({"Action":"\"kill_all\""}),
    ] {
        let mut killed = rows.to_vec();
        killed.push(calls(12, json!([{"name":"manage_subagents","args":args}])));
        fixture.antigravity_parent(&killed);
        assert!(fixture.populate().is_empty(), "{killed:?}");
    }
    let mut listed = rows.to_vec();
    listed.push(calls(
        12,
        json!([{"name":"manage_subagents","args":{"Action":"list"}}]),
    ));
    fixture.antigravity_parent(&listed);
    assert_eq!(fixture.populate().len(), 1);
}

#[test]
fn antigravity_denied_launches_and_quoted_transcripts_are_not_children() {
    let fixture = Fixture::antigravity("denied");
    fixture.antigravity_child(&[child_running()]);
    let quoted = launched(21, LAUNCHED_AT)["content"]
        .as_str()
        .unwrap()
        .replace("Created the", "Command output:\nCreated the");
    fixture.antigravity_parent(&[
        calls(10, json!([invoke("Blocked")])),
        json!({"step_index":11,"source":"MODEL","type":"GENERIC","content":"tool call denied by pre-tool hook: no subagents"}),
        json!({"step_index":21,"source":"MODEL","type":"GENERIC","content":quoted}),
    ]);
    assert!(fixture.populate().is_empty());
}

#[test]
fn antigravity_child_log_decides_when_the_parent_heard_nothing() {
    let fixture = Fixture::antigravity("child-log");
    fixture.antigravity_parent(&[
        calls(10, json!([invoke("Auditor")])),
        launched(11, LAUNCHED_AT),
    ]);
    let started = parse_iso_ms(LAUNCHED_AT).unwrap();
    assert_eq!(fixture.at(started + 1_000).len(), 1, "log not written yet");
    assert!(fixture.at(started + ANTIGRAVITY_FRESH_MS + 1).is_empty());

    fixture.antigravity_child(&[child_running()]);
    let now = now_ms();
    assert_eq!(fixture.at(now).len(), 1);
    assert!(fixture.at(now + ANTIGRAVITY_FRESH_MS + 5_000).is_empty());

    fixture.antigravity_child(&[
        child_running(),
        json!({"step_index":4,"type":"PLANNER_RESPONSE","status":"DONE","content":"Report sent"}),
    ]);
    assert!(fixture.at(now_ms()).is_empty());
}

#[test]
fn hosted_antigravity_chat_reads_its_native_transcript() {
    let mut fixture = Fixture::antigravity("hosted");
    fixture.antigravity_parent(&[
        calls(10, json!([invoke("Auditor")])),
        launched(11, LAUNCHED_AT),
    ]);
    fixture.antigravity_child(&[child_running()]);
    fixture.session.source_path = fixture
        .home
        .join(".multibot/history/chat.history.jsonl")
        .to_string_lossy()
        .into_owned();
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        fixture.session.id.clone(),
        crate::providers::SessionMetaEntry {
            native_session_id: Some("6a127764-6968-4554-a487-4f3ddafe62bf".into()),
            ..Default::default()
        },
    );
    append_active_native_subagents(
        &fixture.home,
        &metadata,
        &HashMap::new(),
        &mut fixture.session,
        now_ms(),
    );
    assert_eq!(labels(&fixture.session.subworkers), ["Auditor"]);
}

#[test]
fn stop_never_sees_native_subagents() {
    let fixture = Fixture::claude("stop");
    fixture.claude_child("abc", json!({}), &running());
    assert_eq!(fixture.populate().len(), 1);
    let processes = crate::subworkers::snapshot_for_session(
        &fixture.home,
        &fixture.session.id,
        AgentKind::Claude,
        &HashMap::new(),
    );
    assert!(processes.workers.is_empty(), "{:?}", processes.workers);
    #[cfg(unix)]
    assert!(!processes.worker_pids.contains(&0));
}

#[test]
fn idle_archived_and_other_agents_get_no_native_subagents() {
    let mut claude = Fixture::claude("skipped");
    claude.claude_child("abc", json!({}), &running());
    let mut antigravity = Fixture::antigravity("skipped-agy");
    antigravity.antigravity_parent(&[
        calls(10, json!([invoke("Auditor")])),
        launched(11, LAUNCHED_AT),
    ]);
    antigravity.antigravity_child(&[child_running()]);
    for fixture in [&mut claude, &mut antigravity] {
        assert_eq!(fixture.populate().len(), 1);
        let agent = fixture.session.agent;
        for other in [AgentKind::Pi, AgentKind::Cursor, AgentKind::Codex] {
            fixture.session.agent = other;
            assert!(fixture.populate().is_empty(), "{other:?}");
        }
        fixture.session.agent = agent;
        fixture.session.archived = true;
        assert!(fixture.populate().is_empty());
        fixture.session.archived = false;
        fixture.session.working = false;
        assert!(fixture.populate().is_empty());
    }
}
