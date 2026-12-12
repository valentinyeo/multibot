use super::*;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("multibot-rooms-{}", fresh_id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn store(&self) -> RoomStore {
        RoomStore::new(&self.0)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sessions() -> Vec<SessionSummary> {
    [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, agent)| SessionSummary {
        id: format!("session-{i}"),
        title: if i < 2 {
            "Code Review".into()
        } else {
            agent.label().into()
        },
        agent,
        ..Default::default()
    })
    .collect()
}
fn room(store: &RoomStore, members: &[SessionSummary]) -> RoomSummary {
    store
        .edit(
            None,
            Some("Planning"),
            &members.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            members,
        )
        .unwrap()
}

#[test]
fn room_crud_and_history_survive_restart() {
    let fixture = Fixture::new();
    let sessions = sessions();
    let created = room(&fixture.store(), &sessions);
    assert_eq!(created.members.len(), 5);
    assert_eq!(created.members[0].alias, "code-review");
    assert_eq!(created.members[1].alias, "code-review-2");
    let (human, turns) = fixture
        .store()
        .post(&created.id, "Hello @code-review", &sessions)
        .unwrap();
    assert_eq!(turns.len(), 1);
    let reply = fixture
        .store()
        .complete(&turns[0].0, "Ready")
        .unwrap()
        .unwrap();
    let reopened = fixture.store();
    let listed = reopened.list().unwrap();
    assert_eq!(listed[0].message_count, 2);
    assert_eq!(listed[0].last_preview.as_deref(), Some("Ready"));
    assert_eq!(
        reopened.history(&created.id, None).unwrap(),
        vec![human, reply.clone()]
    );
    assert_eq!(reopened.history(&created.id, Some(1)).unwrap(), vec![reply]);
    assert!(reopened.history(&created.id, Some(0)).unwrap().is_empty());
    let edited = reopened
        .edit(
            Some(&created.id),
            Some("Renamed"),
            &[sessions[0].id.clone()],
            &sessions,
        )
        .unwrap();
    assert_eq!(edited.name, "Renamed");
    assert_eq!(fixture.store().list().unwrap()[0].members.len(), 1);
    reopened.delete(&created.id).unwrap();
    assert!(fixture.store().list().unwrap().is_empty());
    assert!(fixture.store().history(&created.id, None).is_err());
    assert!(
        !fixture
            .0
            .join(format!(".multibot/rooms/{}.jsonl", created.id))
            .exists()
    );
}

#[test]
fn mentions_route_only_members_and_ignore_code_emails_and_escapes() {
    let fixture = Fixture::new();
    let sessions = sessions();
    let store = fixture.store();
    let created = room(&store, &sessions);
    for (text, expected) in [
        ("Hi @code-review", vec![0]),
        ("Hi @code-review-2, and @pi", vec![1, 3]),
        ("Hi @Antigravity", vec![2]),
        ("Hi @Anything{session-1}", vec![1]),
        ("Hi @Code Review{session-1}", vec![1]),
        ("@code-review @Any{session-0}", vec![0]),
        ("No mentions", vec![0, 1, 2, 3, 4]),
        (
            "me@code-review.com and \\@pi and `@cursor`",
            vec![0, 1, 2, 3, 4],
        ),
        ("```rust\n@code-review\n```\n@pi", vec![3]),
        ("~~~\n@pi\n~~~\n@cursor", vec![4]),
        ("    @pi\n\t@cursor\nhello", vec![0, 1, 2, 3, 4]),
        ("`` @pi ` @cursor `` @code-review-2", vec![1]),
        ("@code-review-extra", vec![0, 1, 2, 3, 4]),
    ] {
        let (message, turns) = store.post(&created.id, text, &sessions).unwrap();
        let ids: Vec<_> = expected
            .into_iter()
            .map(|i| sessions[i].id.clone())
            .collect();
        assert_eq!(message.targets, ids, "{text}");
        assert_eq!(
            turns
                .iter()
                .map(|(t, _)| t.member.session_id.clone())
                .collect::<Vec<_>>(),
            ids
        );
    }
    assert!(store.post(&created.id, "@Code Review", &sessions).is_err());
    let mut active = sessions.clone();
    active.remove(0);
    assert!(
        store
            .post(&created.id, "@code-review only", &active)
            .unwrap()
            .1
            .is_empty()
    );
    assert_eq!(
        store.post(&created.id, "hello", &active).unwrap().1.len(),
        4
    );
}

#[test]
fn completed_reply_is_scoped_deduplicated_and_never_fans_out() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let sessions = sessions();
    let created = room(&store, &sessions);
    let (_, turns) = store
        .post(&created.id, "@code-review hello", &sessions)
        .unwrap();
    let turn = &turns[0].0;
    let reply = store
        .complete(turn, "@pi should not be triggered")
        .unwrap()
        .unwrap();
    assert_eq!(reply.sender_kind, RoomSenderKind::Agent);
    assert_eq!(reply.sender_session_id.as_deref(), Some("session-0"));
    assert_eq!(reply.sender_name, "Code Review");
    assert_eq!(reply.sender_agent, Some(AgentKind::Claude));
    assert!(reply.targets.is_empty());
    assert!(store.complete(turn, "duplicate").unwrap().is_none());
    let mut invalid = turn.clone();
    invalid.member = created.members[1].clone();
    assert!(store.complete(&invalid, "unrequested reply").is_err());
    store.edit(Some(&created.id), None, &[], &sessions).unwrap();
    assert!(store.complete(turn, "removed").unwrap().is_none());
    store.delete(&created.id).unwrap();
    assert!(store.complete(turn, "deleted").unwrap().is_none());
}

#[test]
fn member_ids_accept_local_and_cross_host_sessions_only_when_the_host_is_real() {
    for id in ["session-0", "abc-123", "a_b"] {
        assert!(valid_member_id(id), "{id}");
        assert_eq!(split_member_host_and_id(id), (None, id));
    }
    assert_eq!(
        split_member_host_and_id("VPS Hetzner:session-0"),
        (Some("VPS Hetzner"), "session-0")
    );
    assert!(valid_member_id("VPS Hetzner:session-0"));
    assert!(valid_member_id(&format!(
        "{}:d72676d5-71b7-483f-94d8-3ceeadec1ade",
        "h".repeat(128)
    )));
    for id in [
        "",
        ":",
        ":session-0",
        "VPS Hetzner:",
        "VPS Hetzner:../x",
        "VPS\nHetzner:session-0",
        "a:b:c",
    ] {
        assert!(!valid_member_id(id), "{id}");
        assert_eq!(split_member_host_and_id(id).0, None, "{id}");
    }
    assert!(!valid_member_id(&format!(
        "{}:session-0",
        "h".repeat(129)
    )));
}

fn cross_host_sessions() -> Vec<SessionSummary> {
    vec![
        SessionSummary {
            id: "alpha".into(),
            title: "Alpha".into(),
            agent: AgentKind::Claude,
            ..Default::default()
        },
        SessionSummary {
            id: "VPS Hetzner:beta".into(),
            title: "Endless".into(),
            agent: AgentKind::Codex,
            ..Default::default()
        },
    ]
}

#[test]
fn a_room_holds_and_replies_across_a_local_and_a_cross_host_member() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let sessions = cross_host_sessions();
    let ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
    let created = store
        .edit(None, Some("Cross"), &ids, &sessions)
        .unwrap();
    assert_eq!(
        created
            .members
            .iter()
            .map(|m| m.session_id.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "VPS Hetzner:beta"]
    );
    assert_eq!(created.members[1].alias, "endless");

    // An explicit id routes to the bot on the other server.
    let (message, turns) = store
        .post(&created.id, "@Endless{VPS Hetzner:beta} ship it", &sessions)
        .unwrap();
    assert_eq!(message.targets, ["VPS Hetzner:beta"]);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].0.member.session_id, "VPS Hetzner:beta");
    assert_eq!(turns[0].0.reply_to_peer, None);
    assert!(turns[0].1.contains("New human message:\n@Endless{VPS Hetzner:beta} ship it"));
    // A queued turn on this host still refreshes against the cross-host member id.
    assert!(
        store
            .prompt(&turns[0].0)
            .unwrap()
            .contains("@Endless{VPS Hetzner:beta} ship it")
    );

    let reply = store
        .complete(&turns[0].0, "Shipped")
        .unwrap()
        .unwrap();
    assert_eq!(reply.sender_session_id.as_deref(), Some("VPS Hetzner:beta"));
    assert_eq!(reply.sender_name, "Endless");
    assert_eq!(reply.sender_agent, Some(AgentKind::Codex));

    // Its alias routes there too, and a bare explicit id resolves to the member on the peer.
    assert_eq!(
        store.post(&created.id, "@endless again", &sessions).unwrap().0.targets,
        ["VPS Hetzner:beta"]
    );
    assert_eq!(
        store
            .post(&created.id, "@Endless{beta} again", &sessions)
            .unwrap()
            .0
            .targets,
        ["VPS Hetzner:beta"]
    );
    let edited = store.edit(Some(&created.id), None, &ids, &sessions).unwrap();
    assert_eq!(edited.members.len(), 2);
    assert!(
        store
            .edit(
                Some(&created.id),
                None,
                &["VPS Nowhere:ghost".into()],
                &sessions
            )
            .is_err(),
        "a host with no live session cannot join"
    );
    assert_eq!(store.room_peer_hosts(&created.id).unwrap(), ["VPS Hetzner"]);
}

#[test]
fn room_peer_hosts_lists_each_remote_server_once() {
    assert_eq!(
        member_peer_hosts(["alpha", "VPS Hetzner:beta"]),
        ["VPS Hetzner"]
    );
    assert_eq!(
        member_peer_hosts(["vps hetzner:beta", "VPS Hetzner:gamma", "alpha"]),
        ["vps hetzner"]
    );
}

#[test]
fn format_room_timestamp_is_iso_8601_utc_or_empty() {
    assert_eq!(
        format_room_timestamp(1_700_000_000_000),
        "2023-11-14T22:13:20Z"
    );
    assert_eq!(format_room_timestamp(0), "");
    assert_eq!(format_room_timestamp(u64::MAX), "");
}

#[test]
fn context_includes_recent_replies_once_member_has_taken_its_turn() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let sessions = sessions();
    let created = room(&store, &sessions);
    let (_, turns) = store
        .post(&created.id, "@code-review first", &sessions)
        .unwrap();
    store.complete(&turns[0].0, "The first answer").unwrap();
    let (_, turns) = store.post(&created.id, "@pi second", &sessions).unwrap();
    assert!(turns[0].1.starts_with("Room \"Planning\" recent messages:"));
    let reply = store
        .history(&created.id, None)
        .unwrap()
        .into_iter()
        .find(|m| m.text == "The first answer")
        .unwrap();
    let stamp = format_room_timestamp(reply.timestamp_ms);
    assert_eq!(stamp.len(), 20, "expected ISO-8601 UTC seconds, got {stamp}");
    assert!(stamp.ends_with('Z'));
    assert!(turns[0].1.contains("Code Review: The first answer"));
    assert!(
        turns[0]
            .1
            .contains(&format!("[{stamp}] Code Review: The first answer")),
        "missing injected timestamp in {:?}",
        turns[0].1
    );
    assert!(turns[0].1.contains("New human message:\n@pi second"));
    store.complete(&turns[0].0, "Pi answer").unwrap();
    let (_, turns) = store.post(&created.id, "@pi third", &sessions).unwrap();
    assert!(!turns[0].1.contains("The first answer"));
}

#[test]
fn rejects_path_traversal_duplicate_members_shell_and_invalid_text() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let sessions = sessions();
    for id in ["", ".", "..", "../x", "a/b", "a\\b", "/tmp/x", "a\0b"] {
        assert!(!valid_id(id));
        assert!(store.history(id, None).is_err());
        assert!(store.delete(id).is_err());
        assert!(
            store
                .edit(None, Some("x"), &[id.into()], &sessions)
                .is_err()
        );
    }
    assert!(
        store
            .edit(
                None,
                Some("x"),
                &["session-0".into(), "session-0".into()],
                &sessions
            )
            .is_err()
    );
    assert!(store.edit(None, Some(" "), &[], &sessions).is_err());
    let shell = SessionSummary {
        id: "shell".into(),
        agent: AgentKind::Shell,
        ..Default::default()
    };
    assert!(
        store
            .edit(None, Some("x"), &["shell".into()], &[shell])
            .is_err()
    );
    let created = room(&store, &sessions);
    for text in [" ".to_string(), "\0".to_string(), "x".repeat(MAX_TEXT + 1)] {
        assert!(store.post(&created.id, &text, &sessions).is_err());
    }
}

#[test]
fn partial_append_is_recovered_and_sequences_are_contiguous() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let sessions = sessions();
    let created = room(&store, &sessions);
    store.post(&created.id, "first", &sessions).unwrap();
    let path = store.log_path(&created.id).unwrap();
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(b"{\"partial\":")
        .unwrap();
    assert_eq!(store.history(&created.id, None).unwrap().len(), 1);
    let (message, _) = store.post(&created.id, "second", &sessions).unwrap();
    assert_eq!(message.seq, 2);
    assert_eq!(fixture.store().history(&created.id, None).unwrap().len(), 2);
}

#[test]
fn independent_stores_lock_concurrent_writers() {
    let fixture = Fixture::new();
    let sessions = sessions();
    let created = room(&fixture.store(), &sessions);
    let threads: Vec<_> = (0..4)
        .map(|i| {
            let store = fixture.store();
            let id = created.id.clone();
            let sessions = sessions.clone();
            std::thread::spawn(move || {
                for j in 0..10 {
                    store.post(&id, &format!("{i}-{j}"), &sessions).unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let history = fixture.store().history(&created.id, None).unwrap();
    assert_eq!(history.len(), 40);
    assert_eq!(
        history.iter().map(|m| m.seq).collect::<Vec<_>>(),
        (1..=40).collect::<Vec<_>>()
    );
}

#[cfg(unix)]
#[test]
fn files_are_private_and_symlinks_cannot_escape_store() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::new();
    let store = fixture.store();
    let created = room(&store, &sessions());
    assert_eq!(
        fs::metadata(&store.root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for path in [
        store.root.join("index.json"),
        store.root.join(".lock"),
        store.log_path(&created.id).unwrap(),
    ] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let outside = fixture.0.join("outside");
    fs::write(&outside, b"untouched").unwrap();
    let log = store.log_path(&created.id).unwrap();
    fs::remove_file(&log).unwrap();
    symlink(&outside, &log).unwrap();
    assert!(store.history(&created.id, None).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"untouched");
    fs::remove_file(log).unwrap();
    fs::remove_file(store.root.join("index.json")).unwrap();
    symlink(&outside, store.root.join("index.json")).unwrap();
    assert!(store.list().is_err());
}

#[test]
fn unique_alias_wins_over_duplicate_display_name_and_prose_is_not_an_explicit_id() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut sessions = sessions();
    sessions[0].title = "Bot".into();
    sessions[1].title = "Bot".into();
    let created = room(&store, &sessions);
    assert_eq!(
        store
            .post(&created.id, "@bot", &sessions)
            .unwrap()
            .0
            .targets,
        vec!["session-0"]
    );
    assert_eq!(
        store
            .post(&created.id, "@pi with data {session-0}", &sessions)
            .unwrap()
            .0
            .targets,
        vec!["session-3"]
    );
}

#[test]
fn explicit_id_routes_under_a_custom_renamed_title() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let sessions = sessions();
    let created = room(&store, &sessions);
    for (text, expected) in [
        ("@Custom Renamed Title{session-2} ship it", vec!["session-2"]),
        ("@HT Flags Lead{session-4} and @pi", vec!["session-3", "session-4"]),
        ("@Gone Bot{not-a-member} @pi", vec!["session-3"]),
        ("@code-review and @Code Review{session-1}", vec!["session-0", "session-1"]),
    ] {
        assert_eq!(
            store.post(&created.id, text, &sessions).unwrap().0.targets,
            expected,
            "{text}"
        );
    }
}

#[test]
fn queued_prompt_refreshes_context_and_rechecks_membership() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let sessions = sessions();
    let created = room(&store, &sessions);
    let (_, pending) = store.post(&created.id, "@pi queued", &sessions).unwrap();
    let (_, other) = store
        .post(&created.id, "@code-review now", &sessions)
        .unwrap();
    store
        .complete(&other[0].0, "Arrived while Pi was busy")
        .unwrap();
    assert!(!pending[0].1.contains("Arrived while Pi was busy"));
    assert!(
        store
            .prompt(&pending[0].0)
            .unwrap()
            .contains("Arrived while Pi was busy")
    );
    store
        .edit(
            Some(&created.id),
            None,
            &[sessions[0].id.clone()],
            &sessions,
        )
        .unwrap();
    assert!(store.prompt(&pending[0].0).is_err());
}
