pub mod account;
pub mod browser_pane;
pub mod cache;
pub mod changelog;
pub mod chat_scroll;
pub mod daemon_client;
pub mod daemon_deploy;
pub mod footprint;
pub mod outbox;
pub mod secrets;
pub mod settings;
pub mod smart_sections;
pub mod startup_snapshot;
pub mod sync_store;
pub mod usage_limits;
pub mod voice;
pub mod voice_call;
pub mod workspace_writer;
pub mod workspaces;
pub mod zigshel_import;

pub use daemon_client::{DaemonConnection, DaemonTarget, resolve_ssh_program};
pub use footprint::{FootprintSnapshot, sample_self_footprint};
pub use settings::{
    MultibotSettings, SidebarMode, SlashCommandUsage, SshHostConfig, ThemePreference,
    normalize_local_projects_dir, sanitize_identity_file, slash_command_frecency_score,
    validate_identity_file_str,
};
pub use zigshel_import::{
    import_ssh_hosts_readonly, import_zigshel_bundle_readonly, merge_zigshel_bundle,
};
pub mod crash;

pub mod favicons;
pub mod inbox;
pub mod table;
pub mod terminal;
