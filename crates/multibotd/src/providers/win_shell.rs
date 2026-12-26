//! PowerShell and CMD sessions on `This PC`. The desktop runs the console itself, so a session
//! is just its `metadata.json` record, unlike a tmux shell that exists on its own.
use super::{MetadataStore, SessionMetaEntry};
use multibot_proto::{AgentKind, LocalWindowsShell, SessionSummary, TurnOrigin};
use std::path::Path;

/// `"<name> · <folder>"`, split on both separators so it reads the same on every platform.
pub fn describe(name: &str, cwd: &str) -> String {
    match cwd.rsplit(['/', '\\']).find(|part| !part.is_empty()) {
        Some(folder) => format!("{name} · {folder}"),
        None => name.into(),
    }
}

/// The sidebar row for `entry`, or `None` when it is not a local Windows shell.
pub fn summary(id: &str, entry: &SessionMetaEntry) -> Option<SessionSummary> {
    let source_path = entry.source_path.clone()?;
    let shell = LocalWindowsShell::from_source_path(&source_path)?;
    let cwd = entry.cwd.as_deref().unwrap_or_default();
    Some(SessionSummary {
        id: id.into(),
        agent: AgentKind::Shell,
        last_turn_origin: TurnOrigin::System,
        title: entry
            .title
            .clone()
            .unwrap_or_else(|| describe(shell.label(), cwd)),
        cwd: entry.cwd.clone(),
        cwd_exists: entry.cwd.as_deref().map(|cwd| Path::new(cwd).is_dir()),
        source_path,
        updated_at_ms: entry.updated_at_ms,
        archived: entry.archived == Some(true),
        last_assistant_preview: Some(describe(shell.id(), cwd)),
        ..Default::default()
    })
}

pub fn discover_sessions(metadata: &MetadataStore) -> Vec<SessionSummary> {
    metadata
        .sessions
        .iter()
        .filter_map(|(id, entry)| summary(id, entry))
        .collect()
}
