use multibot_core::{
    settings::MultibotSettings, workspace_writer::WorkspaceWriter, workspaces::WorkspaceStore,
};
use std::sync::OnceLock;

static WRITER: OnceLock<WorkspaceWriter> = OnceLock::new();

pub(crate) fn save(store: &WorkspaceStore) -> anyhow::Result<()> {
    if WRITER.get().is_none() {
        let writer = WorkspaceWriter::new(MultibotSettings::workspaces_path())?;
        let _ = WRITER.set(writer);
    }
    WRITER.get().unwrap().save(store);
    Ok(())
}

pub(crate) fn flush() {
    if let Some(writer) = WRITER.get()
        && let Err(err) = writer.flush()
    {
        eprintln!("Workspace save failed: {err:#}");
    }
}
