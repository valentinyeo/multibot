use super::*;

impl ProcessManager {
    /// The conversation `agy` must resume for `session_id`, so clicking an existing chat never
    /// starts a blank one.
    ///
    /// `metadata.json` only knows chats this daemon spawned. A chat the user opens from
    /// `brain/<uuid>/.system_generated/logs/transcript.jsonl` was never recorded there, but its
    /// own id *is* the conversation id.
    pub(super) fn resolve_agy_conversation(
        &self,
        session_id: &str,
        is_new_session: bool,
    ) -> Option<String> {
        if is_new_session {
            return None;
        }
        let meta = MetadataStore::load(&self.home);
        let recorded = meta
            .get(session_id)
            .and_then(|e| e.native_session_id.clone())
            .filter(|id| is_conversation_id(id));
        recorded
            .or_else(|| {
                native_brain_transcript(&self.home, session_id).map(|_| session_id.to_string())
            })
            .or_else(|| {
                meta.get(session_id)
                    .and_then(|e| e.source_path.clone())
                    .map(PathBuf::from)
                    .and_then(|p| crate::providers::antigravity::brain_conversation_id(&p))
            })
            .or_else(|| {
                crate::providers::antigravity::brain_conversation_id(
                    &crate::providers::antigravity::transcript_target(
                        &self.home,
                        session_id,
                        &hosted_history_path(&self.home, session_id),
                    ),
                )
            })
    }

    /// Keep a resumed native chat discoverable after its process exits.
    pub(super) fn record_resumed_agy_session(
        &self,
        conversation: &str,
        cwd: Option<&str>,
        source_path: &Path,
    ) {
        let _ = MetadataStore::update(&self.home, |meta| {
            let canonical_source =
                std::fs::canonicalize(source_path).unwrap_or_else(|_| source_path.to_path_buf());
            let owner = meta
                .sessions
                .iter()
                .filter(|(id, entry)| {
                    entry
                        .agent
                        .is_none_or(|agent| agent == AgentKind::Antigravity)
                        && (id.as_str() == conversation
                            || entry.native_session_id.as_deref() == Some(conversation)
                            || entry.source_path.as_deref().is_some_and(|source| {
                                let path = Path::new(source);
                                std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
                                    == canonical_source
                            }))
                })
                .max_by_key(|(id, entry)| {
                    (crate::providers::session_metadata_priority(id, entry), *id)
                })
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| conversation.to_string());
            let entry = meta.sessions.entry(owner).or_default();
            entry.cwd = entry.cwd.take().or_else(|| cwd.map(String::from));
            entry.agent = Some(AgentKind::Antigravity);
            entry.source_path = Some(source_path.to_string_lossy().to_string());
            entry.native_session_id = Some(conversation.to_string());
            entry.updated_at_ms = now_ms();
        });
    }

    pub(super) fn agy_history_sink(&self, session_id: &str, conversation: Option<&str>) -> PathBuf {
        if let Some(native) = conversation.and_then(|id| native_brain_transcript(&self.home, id)) {
            return native;
        }
        let recorded = MetadataStore::load(&self.home)
            .get(session_id)
            .and_then(|entry| entry.source_path.clone())
            .map(PathBuf::from)
            .filter(|path| path.starts_with(self.home.join(".multibot")));
        recorded.unwrap_or_else(|| hosted_history_path(&self.home, session_id))
    }
}
