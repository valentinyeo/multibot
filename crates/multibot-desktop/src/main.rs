#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod account;
mod app;
#[cfg(windows)]
mod browser_cdp;
mod browser_pane;
mod chat_composer_attachments;
mod chat_fork;
mod chat_info;
mod chat_view;
mod computer_view;
mod crash_capture;
mod external_url;
mod icons;
mod inbox;
mod mention_picker;
mod mermaid;
mod palette;
mod provider_switch;
mod rooms;
mod settings;
mod shell_host;
mod sidebar;
// Linux only runs the launch policy tests.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod single_instance;
mod slash_picker;
mod startup_snapshot;
mod startup_snapshot_writer;
mod state;
mod system_notifications;
mod table_modal;
mod terminal_pane;
mod theme;
mod tray_policy;
mod update_ui;
mod voice;
// Linux builds the stub speaker only; the duplex processor runs on Windows.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod voice_audio;
mod voice_call;
mod voice_call_view;
#[cfg(windows)]
mod windows_tray;
mod workspace_persistence;

use app::{
    ArchiveSession, BrowseCommands, CaptureBrowserPane, CloseOverlay, CopyLatestCodeBlock,
    DeleteSession, FindInChat, FocusBrowserPane, FontZoomIn, FontZoomOut, FontZoomReset,
    ForceSendQueued, InboxNext, InboxNextSplit, InboxPrev, InboxPrevSplit, JumpSession1,
    JumpSession2, JumpSession3, JumpSession4, JumpSession5, JumpSession6, JumpSession7,
    JumpSession8, JumpSession9, JumpWorkspace1, JumpWorkspace2, JumpWorkspace3, JumpWorkspace4,
    JumpWorkspace5, JumpWorkspace6, JumpWorkspace7, JumpWorkspace8, JumpWorkspace9,
    LauncherNextScope, LauncherPrevScope, MarkSessionUnread, MoveSessionDown, MoveSessionUp, MoveSessionWaiting, MultibotView,
    NewSession, NewWindow, NextSession, NextWorkspace, OpenDissolved, OpenDone, OpenHibernated,
    OpenInbox, OpenPalette, OpenShortcuts, OpenWorkspaces, PrevSession, PrevWorkspace,
    ReconnectSession, RemindSession, RenameActiveSession, ReopenClosedSession, SnoozeWorkspace,
    ToggleBrowserPane, ToggleFavorite, ToggleFullscreen, ToggleGroup, ToggleHibernateMode,
    ToggleInbox, ToggleSettings, ToggleSidebar, ToggleTerminal, ToggleUnreadOnly, ToggleVoiceCall,
    UndoWaiting, VoiceDictation, WorkspaceViewAll, WorkspaceViewFavorites, WorkspaceViewFrequent,
};
use gpui_kit::{
    App, AppContext, Bounds, KeyBinding, Pixels, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use multibot_core::MultibotSettings;
use multibot_gpu::{ENV_GPU_LUID, ENV_GPU_MODE, ENV_GPU_REPORT_PATH, GpuPreference};
use multibot_updater::{
    UPDATE_READY_ARG, cleanup_old_update_artifacts, filter_preserved_cli_args, is_cli_flag,
    signal_update_ready,
};

fn is_smoke_test_launch(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--smoke-test")
}

fn resolve_gpu_preference(args: &[String], settings: &MultibotSettings) -> GpuPreference {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(val) = arg.strip_prefix("--gpu=") {
            return GpuPreference::from_cli_arg(val);
        }
        if arg == "--gpu"
            && let Some(val) = iter.next()
        {
            return GpuPreference::from_cli_arg(val);
        }
    }
    if is_smoke_test_launch(args) {
        GpuPreference::SoftwareOnly
    } else {
        settings.gpu.clone()
    }
}

fn configure_gpu_env_before_gpui(pref: &GpuPreference) {
    let report_path = MultibotSettings::gpu_report_path();
    let _ = std::fs::remove_file(&report_path);

    // SAFETY: called once at the start of `main()` before GPUI or Tokio spawns any threads. The
    // single-instance thread exists only on Windows, where changing the environment is thread-safe.
    unsafe {
        std::env::set_var(ENV_GPU_MODE, pref.env_mode_value());
        if let Some(luid) = pref.env_luid_value() {
            std::env::set_var(ENV_GPU_LUID, luid);
        } else {
            std::env::remove_var(ENV_GPU_LUID);
        }
        std::env::set_var(ENV_GPU_REPORT_PATH, &report_path);
    }
}

pub fn bind_multibot_keys(cx: &mut App) {
    cx.bind_keys([
        // Slice 1 (20 bindings)
        KeyBinding::new("ctrl-enter", ForceSendQueued, None),
        KeyBinding::new("ctrl-enter", ForceSendQueued, Some("Input")),
        KeyBinding::new("ctrl-k", OpenPalette, None),
        KeyBinding::new("ctrl-shift-k", OpenPalette, None),
        KeyBinding::new("alt-i", OpenInbox, None),
        KeyBinding::new("ctrl-shift-i", ToggleInbox, None),
        KeyBinding::new("ctrl-,", ToggleSettings, None),
        KeyBinding::new("ctrl-shift-b", ToggleSidebar, None),
        KeyBinding::new("ctrl-shift-f", ToggleFullscreen, None),
        // Slice 5 — built-in terminal pane
        KeyBinding::new("alt-c", ToggleTerminal, None),
        KeyBinding::new("alt-a", ToggleBrowserPane, None),
        KeyBinding::new("alt-q", FocusBrowserPane, None),
        KeyBinding::new("ctrl-shift-s", CaptureBrowserPane, None),
        KeyBinding::new("ctrl-n", NewWindow, None),
        KeyBinding::new("f1", OpenShortcuts, None),
        KeyBinding::new("escape", CloseOverlay, None),
        // Ctrl+D is captured in Chat View before the composer; terminal Ctrl+D stays local.
        KeyBinding::new("ctrl-shift-space", VoiceDictation, None),
        KeyBinding::new("alt-shift-v", ToggleVoiceCall, None),
        KeyBinding::new("ctrl-tab", NextSession, None),
        KeyBinding::new("ctrl-shift-tab", PrevSession, None),
        KeyBinding::new("ctrl-1", JumpSession1, None),
        KeyBinding::new("ctrl-2", JumpSession2, None),
        KeyBinding::new("ctrl-3", JumpSession3, None),
        KeyBinding::new("ctrl-4", JumpSession4, None),
        KeyBinding::new("ctrl-5", JumpSession5, None),
        KeyBinding::new("ctrl-6", JumpSession6, None),
        KeyBinding::new("ctrl-7", JumpSession7, None),
        KeyBinding::new("ctrl-8", JumpSession8, None),
        KeyBinding::new("ctrl-9", JumpSession9, None),
        // Slice 3 — Session lifecycle & sidebar structure (9 bindings)
        KeyBinding::new("ctrl-t", NewSession, None),
        KeyBinding::new("alt-t", NewSession, None),
        KeyBinding::new("ctrl-shift-w", DeleteSession, None),
        KeyBinding::new("ctrl-shift-e", ArchiveSession, None),
        KeyBinding::new("ctrl-shift-t", ReopenClosedSession, None),
        KeyBinding::new("ctrl-shift-r", ReconnectSession, None),
        KeyBinding::new("ctrl-shift-up", MoveSessionUp, None),
        KeyBinding::new("ctrl-shift-down", MoveSessionDown, None),
        KeyBinding::new("ctrl-g", ToggleGroup, None),
        // Slice 3 — Inbox & session triage (6 bindings)
        KeyBinding::new("alt-j", InboxNext, None),
        KeyBinding::new("alt-k", InboxPrev, None),
        KeyBinding::new("ctrl-shift-u", ToggleUnreadOnly, None),
        KeyBinding::new("alt-u", MarkSessionUnread, None),
        KeyBinding::new("alt-e", MoveSessionWaiting, None),
        KeyBinding::new("alt-shift-e", OpenDone, None),
        KeyBinding::new("alt-shift-h", OpenHibernated, None),
        KeyBinding::new("alt-shift-d", OpenDissolved, None),
        KeyBinding::new("tab", ToggleHibernateMode, Some("HibernatePicker")),
        KeyBinding::new("tab", LauncherNextScope, Some("DraftProjectPicker")),
        KeyBinding::new("shift-tab", LauncherPrevScope, Some("DraftProjectPicker")),
        KeyBinding::new("ctrl-h", RemindSession, None),
        KeyBinding::new("alt-h", RemindSession, None),
        KeyBinding::new("alt-z", UndoWaiting, None),
        // Slice 3 — Workspaces & views (17 bindings)
        KeyBinding::new("alt-shift-w", OpenWorkspaces, None),
        KeyBinding::new("alt-s", ToggleFavorite, None),
        KeyBinding::new("ctrl-shift-y", SnoozeWorkspace, None),
        KeyBinding::new("alt-1", JumpWorkspace1, None),
        KeyBinding::new("alt-2", JumpWorkspace2, None),
        KeyBinding::new("alt-3", JumpWorkspace3, None),
        KeyBinding::new("alt-4", JumpWorkspace4, None),
        KeyBinding::new("alt-5", JumpWorkspace5, None),
        KeyBinding::new("alt-6", JumpWorkspace6, None),
        KeyBinding::new("alt-7", JumpWorkspace7, None),
        KeyBinding::new("alt-8", JumpWorkspace8, None),
        KeyBinding::new("alt-9", JumpWorkspace9, None),
        KeyBinding::new("alt-left", PrevWorkspace, None),
        KeyBinding::new("alt-right", NextWorkspace, None),
        KeyBinding::new("alt-shift-1", WorkspaceViewAll, None),
        KeyBinding::new("alt-shift-2", WorkspaceViewFrequent, None),
        KeyBinding::new("alt-shift-3", WorkspaceViewFavorites, None),
        // Slice 3 — System inline rename (1 binding)
        KeyBinding::new("f2", RenameActiveSession, None),
        // Slice 4 — Rich Chat View & font zoom (7 bindings)
        KeyBinding::new("ctrl-shift-d", CopyLatestCodeBlock, None),
        KeyBinding::new("ctrl-f", FindInChat, None),
        KeyBinding::new("ctrl-/", BrowseCommands, None),
        KeyBinding::new("ctrl-=", FontZoomIn, None),
        KeyBinding::new("ctrl-+", FontZoomIn, None),
        KeyBinding::new("ctrl--", FontZoomOut, None),
        KeyBinding::new("ctrl-0", FontZoomReset, None),
        // Inbox split cycling (scoped to "Inbox" context to override gpui_base::Root Tab/TabPrev)
        KeyBinding::new("tab", InboxNextSplit, Some("Inbox")),
        KeyBinding::new("shift-tab", InboxPrevSplit, Some("Inbox")),
    ]);
}

fn window_title() -> String {
    format!("Multibot v{}", multibot_proto::build_version())
}

#[test]
fn window_title_includes_current_build_version() {
    assert_eq!(
        window_title(),
        format!("Multibot v{}", multibot_proto::build_version())
    );
}

#[test]
fn app_icon_is_valid_ico_with_multiple_sizes() {
    let icon = include_bytes!("../assets/multibot.ico");
    assert_eq!(&icon[..4], &[0, 0, 1, 0]);
    let count = u16::from_le_bytes([icon[4], icon[5]]) as usize;
    assert!(count > 1);
    let entries = &icon[6..6 + count * 16];
    let mut sizes = std::collections::BTreeSet::new();
    for entry in entries.as_chunks::<16>().0 {
        let width = if entry[0] == 0 {
            256
        } else {
            u16::from(entry[0])
        };
        let height = if entry[1] == 0 {
            256
        } else {
            u16::from(entry[1])
        };
        sizes.insert((width, height));
        let length = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        assert!(length > 0 && offset >= 6 + count * 16 && offset + length <= icon.len());
    }
    assert!(sizes.len() > 1);
    assert!(sizes.contains(&(16, 16)));
    assert!(sizes.contains(&(256, 256)));
}

/// Starts the background bridge that lets agents on the user's servers reach this laptop. It
/// outlives this window, follows the settings by itself, and exits at once if one already runs.
#[cfg(windows)]
fn start_host_bridge() {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let Some(daemon) = MultibotView::find_local_daemon() else {
        return;
    };
    let _ = Command::new(daemon)
        .arg("--host-bridge")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS)
        .spawn();
}

fn startup_window_bounds(bounds: Bounds<Pixels>) -> WindowBounds {
    WindowBounds::Maximized(bounds)
}

#[test]
fn startup_is_always_maximized() {
    let bounds = Bounds {
        origin: gpui_kit::point(px(10.0), px(20.0)),
        size: size(px(1260.0), px(800.0)),
    };
    assert!(
        matches!(startup_window_bounds(bounds), WindowBounds::Maximized(actual) if actual == bounds)
    );
}

fn main() {
    crash_capture::install_crash_handlers();
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.iter().any(|a| a == "--version" || a == "-V") {
        println!("multibot {}", multibot_proto::build_version());
        return;
    }

    let smoke_test = is_smoke_test_launch(&raw_args);
    let is_update_ready_launch =
        !smoke_test && raw_args.iter().any(|a| is_cli_flag(a, UPDATE_READY_ARG));

    // Before the cleanup below, so a second launch never deletes files of an update the running
    // instance is applying.
    #[cfg(windows)]
    let Some(instance) =
        single_instance::begin(single_instance::SingleInstanceMode::from_args(&raw_args))
    else {
        return;
    };

    let preserved_cli_args = filter_preserved_cli_args(&raw_args);

    // Normal startup: silently remove stale `.old`/`.previous`/`.failed`/`.tmp` binaries
    // and leftover `staging-*` directories while preserving `rejected.txt`.
    // On `--update-ready` launches, defer cleanup until AFTER window creation + readiness signal
    // so the previous updating process can observe `.multibot-update-ready` and exit first.
    if !smoke_test
        && !is_update_ready_launch
        && let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let _ = cleanup_old_update_artifacts(exe_dir, &MultibotSettings::updates_dir());
    }

    #[cfg(windows)]
    if !smoke_test {
        start_host_bridge();
    }

    let settings = if smoke_test {
        MultibotSettings::default()
    } else {
        MultibotSettings::load()
    };
    configure_gpu_env_before_gpui(&resolve_gpu_preference(&raw_args, &settings));

    let runtime = std::sync::Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("failed to start tokio runtime"),
    );

    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        if !smoke_test {
            cx.set_app_identity(
                system_notifications::APP_IDENTITY_ID,
                system_notifications::APP_IDENTITY_NAME,
            );
            system_notifications::install_response_handler(cx);
        }
        cx.on_app_quit(|cx| {
            if let Some(store) = cx.try_global::<state::SharedAppStore>() {
                store.flush_startup_snapshot();
            }
            workspace_persistence::flush();
            #[cfg(windows)]
            {
                windows_tray::remove_icon(cx);
                single_instance::release(cx);
            }
            async {}
        })
        .detach();
        // Closing the last window must end the process. Without this, GPUI destroys every HWND
        // and the process lives on headless, holding an image lock on `multibot.exe.old`.
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let system_appearance = cx.window_appearance();
        theme::apply_theme_preference(settings.theme, system_appearance, cx);
        bind_multibot_keys(cx);
        if smoke_test {
            state::SharedAppStore::init(cx, settings.clone());
        } else {
            state::SharedAppStore::init_persisted_with_args(
                cx,
                settings.clone(),
                preserved_cli_args,
            );
        }

        let bounds = Bounds::centered(None, size(px(1260.0), px(800.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(startup_window_bounds(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(window_title().into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let rt = runtime.clone();
        let (_handle, view) = gpui_kit::open_window(options, cx, move |window, cx| {
            if smoke_test {
                window.on_next_frame(|_, cx| {
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(500))
                            .await;
                        cx.update(|cx| cx.quit());
                    })
                    .detach();
                });
            }
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .expect("failed to open Multibot window");
        #[cfg(windows)]
        windows_tray::sync_icon(cx);

        if !smoke_test {
            view.update(cx, |v, cx| {
                v.load_persisted_workspace_state(cx);
                v.sync_workspace_to_shared(cx);
                v.enable_disk_persistence();
                v.start_update_runtime(cx);
                v.auto_connect_configured_hosts(cx);
            });
        }

        // Signal update readiness ONLY AFTER GPUI/DXGI window creation succeeded!
        if is_update_ready_launch && let Ok(exe) = std::env::current_exe() {
            let _ = signal_update_ready(&exe);
            if let Some(exe_dir) = exe.parent().map(std::path::Path::to_path_buf) {
                let updates_dir = MultibotSettings::updates_dir();
                runtime.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = cleanup_old_update_artifacts(&exe_dir, &updates_dir);
                    })
                    .await;
                });
            }
        }
        #[cfg(windows)]
        instance.attach(cx);
    });

    // GPUI has already run `on_app_quit` and flushed persistence. Exit hard so a lingering
    // Tokio blocking task cannot keep a windowless `multibot.exe` alive after shutdown.
    std::process::exit(0);
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn smoke_test_requires_exact_flag() {
        assert!(is_smoke_test_launch(&args(&["--gpu=warp", "--smoke-test"])));
        assert!(!is_smoke_test_launch(&args(&[])));
        assert!(!is_smoke_test_launch(&args(&["--smoke-test=false"])));
    }

    #[test]
    fn gpu_precedence_is_explicit_then_smoke_then_settings() {
        let settings = MultibotSettings {
            gpu: GpuPreference::SpecificLuid {
                luid: "abcd:1234".into(),
            },
            ..Default::default()
        };
        assert_eq!(resolve_gpu_preference(&args(&[]), &settings), settings.gpu);
        assert_eq!(
            resolve_gpu_preference(&args(&["--smoke-test"]), &settings),
            GpuPreference::SoftwareOnly
        );
        for values in [
            vec!["--smoke-test", "--gpu=auto"],
            vec!["--gpu", "auto", "--smoke-test"],
        ] {
            assert_eq!(
                resolve_gpu_preference(&args(&values), &settings),
                GpuPreference::AutoIntegrated
            );
        }
        assert_eq!(
            resolve_gpu_preference(&args(&["--gpu=warp"]), &settings),
            GpuPreference::SoftwareOnly
        );
    }

    #[test]
    fn preserved_cli_args_keep_smoke_and_gpu_flags() {
        let raw = args(&["--smoke-test", "--gpu=warp", UPDATE_READY_ARG]);
        let preserved = filter_preserved_cli_args(&raw);
        assert!(is_smoke_test_launch(&preserved));
        assert_eq!(
            resolve_gpu_preference(&preserved, &MultibotSettings::default()),
            GpuPreference::SoftwareOnly
        );
        assert!(!preserved.iter().any(|arg| arg == UPDATE_READY_ARG));
    }
}
