use super::*;

#[test]
fn superseded_sources_are_hidden_only_when_replacement_exists_and_not_explicitly_unarchived() {
    for format in ["legacy", "previous", "source"] {
        for target_exists in [false, true] {
            for unarchived in [false, true] {
                let home = unique_temp_dir("superseded");
                let mut metadata = MetadataStore::default();
                for id in ["old", "current"]
                    .into_iter()
                    .filter(|id| *id == "old" || target_exists)
                {
                    seed_claude_transcript_named(&home, id, "Triage LC", 1);
                    metadata.sessions.insert(
                        id.into(),
                        SessionMetaEntry {
                            title: Some("Triage LC".into()),
                            agent: Some(AgentKind::Claude),
                            source_path: Some(
                                home.join(format!(".claude/projects/-repo/{id}.jsonl"))
                                    .to_string_lossy()
                                    .into(),
                            ),
                            archived: (id == "old" && unarchived).then_some(false),
                            ..Default::default()
                        },
                    );
                }
                metadata.save(&home).unwrap();
                let (record, body) = if format == "legacy" {
                    (home.join(".local/state/multiprompt/chat-names.json"), serde_json::json!({
                        "triage": {"name": "Triage LC", "sid": "old", "conversation": "current"},
                        "same": {"sid": "current", "conversation": "current"},
                        "missing": {"sid": "current"}
                    }).to_string())
                } else {
                    (
                        home.join(".multibot/handovers/current.handover-context.json"),
                        serde_json::json!({
                            (format): {"id": "old"}
                        })
                        .to_string(),
                    )
                };
                fs::create_dir_all(record.parent().unwrap()).unwrap();
                fs::write(&record, &body).unwrap();
                let hidden = target_exists && !unarchived;
                let listed = discover_all_sessions_owned(&home, 50, false);
                assert_eq!(
                    listed.iter().any(|s| s.id == "old"),
                    !hidden,
                    "{format}, target={target_exists}, unarchived={unarchived}"
                );
                assert_eq!(
                    listed.len(),
                    usize::from(target_exists) + usize::from(!hidden)
                );
                let history = discover_all_sessions_owned(&home, 50, true);
                assert_eq!(
                    history.iter().find(|s| s.id == "old").unwrap().archived,
                    hidden
                );
                assert_eq!(fs::read_to_string(&record).unwrap(), body);
                fs::remove_dir_all(home).unwrap();
            }
        }
    }
}

#[test]
fn legacy_and_daemon_handover_chain_leaves_only_the_current_named_chat() {
    let home = unique_temp_dir("superseded-chain");
    let mut metadata = MetadataStore::default();
    for id in ["root", "intermediate", "current"] {
        seed_claude_transcript_named(&home, id, "Triage LC", 1);
        metadata.sessions.insert(
            id.into(),
            SessionMetaEntry {
                title: Some("Triage LC".into()),
                agent: Some(AgentKind::Claude),
                source_path: Some(
                    home.join(format!(".claude/projects/-repo/{id}.jsonl"))
                        .to_string_lossy()
                        .into(),
                ),
                ..Default::default()
            },
        );
    }
    metadata.save(&home).unwrap();
    let legacy = home.join(".local/state/multiprompt/chat-names.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let body = r#"{"triage":{"name":"Triage LC","sid":"root","conversation":"intermediate"}}"#;
    fs::write(&legacy, body).unwrap();
    let handover = home.join(".multibot/handovers/current.handover-context.json");
    fs::create_dir_all(handover.parent().unwrap()).unwrap();
    fs::write(&handover, r#"{"previous":{"id":"intermediate"}}"#).unwrap();
    let listed = discover_all_sessions_owned(&home, 50, false);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "current");
    assert_eq!(listed[0].title, "Triage LC");
    metadata.sessions.get_mut("current").unwrap().archived = Some(true);
    metadata.save(&home).unwrap();
    assert!(
        discover_all_sessions_owned(&home, 50, false).is_empty(),
        "archiving the replacement must not revive its ancestors"
    );
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let manager = crate::process::ProcessManager::new(home.clone(), tx.clone());
    manager.unarchive_session(&tx, "root".into());
    let listed = discover_all_sessions_owned(&home, 50, false);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "root");
    assert_eq!(fs::read_to_string(legacy).unwrap(), body);
    fs::remove_dir_all(home).unwrap();
}
