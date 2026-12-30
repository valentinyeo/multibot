use super::*;
use crate::slash_picker::TriggerMode;
use gpui_kit::{TestAppContext, test::TestWindowExt};
use multibot_core::cache::CachedSession;
use multibot_core::workspaces::{PaletteCategory, PaletteRow};
use multibot_proto::{MessageBlock, SlashCommandItem, TodoItem, TodoStatus, ToolStatus};
use multibot_updater::{ReleaseInfo, WindowsAssetInfo};
use std::sync::atomic::{AtomicU64, Ordering};

static APP_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn open_test_view_with_entity(
    cx: &mut TestAppContext,
) -> (gpui_kit::AnyWindowHandle, Entity<MultibotView>) {
    open_test_view_with_settings(cx, MultibotSettings::default(), WindowOptions::default())
}

fn open_test_view_with_settings(
    cx: &mut TestAppContext,
    settings: MultibotSettings,
    options: WindowOptions,
) -> (gpui_kit::AnyWindowHandle, Entity<MultibotView>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
        SharedAppStore::init(cx, settings);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    cx.update(|cx| {
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    })
}

fn open_test_view(cx: &mut TestAppContext) -> gpui_kit::AnyWindowHandle {
    open_test_view_with_entity(cx).0
}

fn make_session(id: &str, agent: AgentKind, title: &str, working: bool) -> SessionSummary {
    SessionSummary {
        id: id.into(),
        agent,
        title: title.into(),
        cwd: Some("/srv/app".into()),
        updated_at_ms: 1_700_000_000_000,
        working,
        source_path: format!("/tmp/{id}.jsonl"),
        ..Default::default()
    }
}

fn install_test_host(
    cx: &mut App,
    label: &str,
) -> (
    mpsc::UnboundedReceiver<ClientRequest>,
    oneshot::Receiver<()>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let store = cx.global_mut::<SharedAppStore>();
    store.host_connections.insert(
        label.into(),
        HostConnectionState {
            host_label: label.into(),
            target: DaemonTarget::local("/unused-in-headless-tests".into(), &MultibotSettings::default()),
            status: "Connected".into(),
            connected: true,
            manually_disconnected: false,
            reconnect_attempt: 0,
            daemon_tx: Some(tx),
            shutdown_tx: Some(shutdown_tx),
            connection_gen: 1,
            daemon_version: Some("0.1.0".into()),
            daemon_binary_hash: None,
            daemon_upgrade_attempted: false,
            daemon_upgrade_staged: false,
            sessions: Vec::new(),
        },
    );
    store.refresh_connection_summary();
    store.bump_revision();
    (rx, shutdown_rx)
}

// =====================================================================
// Slice 5 — built-in Alt+C terminal pane (lazy lifecycle + obsidian grid)
// =====================================================================

/// Stub shell for headless tests: prints a marker and stays alive so the pane keeps a
/// live child until the test closes it.
fn stub_terminal_command() -> crate::terminal_pane::TerminalCommand {
    crate::terminal_pane::TerminalCommand {
        program: if cfg!(windows) {
            "cmd.exe".to_string()
        } else {
            "/bin/sh".to_string()
        },
        args: if cfg!(windows) {
            vec![
                "/C".to_string(),
                "echo mbru-6-terminal-ready & ping -n 30 127.0.0.1 >NUL".to_string(),
            ]
        } else {
            vec![
                "-c".to_string(),
                "echo mbru-6-terminal-ready; sleep 30".to_string(),
            ]
        },
        cwd: None,
    }
}

/// Waits (bounded) for the pane's grid to show `needle`. The PTY reader is a real OS
/// thread, so the test must let it deliver bytes before asserting.
fn wait_for_terminal_output(
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
    view: &Entity<MultibotView>,
    needle: &str,
) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        // The PTY reader thread cannot wake a headless GPUI scheduler, so pull the
        // emulator snapshot ourselves before each frame.
        view.update(cx, |view, _cx| view.refresh_terminal_screen());
        window.render_frame(cx);
        let value = window
            .try_find("terminal-grid")
            .and_then(|snapshot| snapshot.value().map(str::to_string))
            .unwrap_or_default();
        if value.contains(needle) || std::time::Instant::now() >= deadline {
            return value;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

// =====================================================================
// Slice 5 — lazy Computer View pane (MBRU-7)
// =====================================================================

/// Ids the pane mounts while it is open, and which must be absent when it closes.
const COMPUTER_VIEW_IDS: [&str; 6] = [
    "computer-pane",
    "computer-header",
    "computer-status",
    "computer-url-input",
    "computer-close",
    "computer-split-divider",
];

fn assert_computer_view_unmounted(window: &mut gpui_kit::Window) {
    for id in COMPUTER_VIEW_IDS {
        assert!(
            window.try_find(id).is_none(),
            "closed Computer View must not mount {id}"
        );
    }
}

#[path = "app_tests/composer.rs"]
mod composer;
#[path = "app_tests/computer_view.rs"]
mod computer_view;
#[path = "app_tests/ctrl_k_toggle.rs"]
mod ctrl_k_toggle;
#[path = "app_tests/daemon.rs"]
mod daemon;
#[path = "app_tests/dictation.rs"]
mod dictation;
#[path = "app_tests/fold_updates.rs"]
mod fold_updates;
#[path = "app_tests/history_pagination.rs"]
mod history_pagination;
#[path = "app_tests/hosts.rs"]
mod hosts;
#[path = "app_tests/inbox.rs"]
mod inbox;
#[path = "app_tests/outbox.rs"]
mod outbox;
#[path = "app_tests/queued_nav.rs"]
mod queued_nav;
#[path = "app_tests/renaming_1.rs"]
mod renaming_1;
#[path = "app_tests/renaming_2.rs"]
mod renaming_2;
#[path = "app_tests/repo_favicons.rs"]
mod repo_favicons;
#[path = "app_tests/rooms.rs"]
mod rooms;
#[path = "app_tests/sessions.rs"]
mod sessions;
#[path = "app_tests/settings.rs"]
mod settings;
#[path = "app_tests/settings_workspaces.rs"]
mod settings_workspaces;
#[path = "app_tests/shell_layout.rs"]
mod shell_layout;
#[path = "app_tests/shortcuts_1.rs"]
mod shortcuts_1;
#[path = "app_tests/shortcuts_2.rs"]
mod shortcuts_2;
#[path = "app_tests/sidebar_groups.rs"]
mod sidebar_groups;
#[path = "app_tests/startup_snapshot.rs"]
mod startup_snapshot;
#[path = "app_tests/system_notifications.rs"]
mod system_notifications;
#[path = "app_tests/terminal.rs"]
mod terminal;
#[path = "app_tests/tray.rs"]
mod tray;
#[path = "app_tests/updates.rs"]
mod updates;
#[path = "app_tests/usage_limits.rs"]
mod usage_limits;
#[path = "app_tests/voice_call.rs"]
mod voice_call;
#[path = "app_tests/workspaces.rs"]
mod workspaces;

#[path = "app_tests/shared.rs"]
mod shared;
