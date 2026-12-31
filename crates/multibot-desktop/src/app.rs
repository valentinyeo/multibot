pub(crate) use actions::*;
use focus::FocusLayoutSignature;
pub(crate) use outbox::parse_outbox_session_key;
use shared::{backfill_zigshel_workspaces, should_backfill_zigshel_workspaces};
#[cfg(test)]
#[path = "app_test_support.rs"]
mod test_support;
#[path = "app_state.rs"]
mod view_state;
use view_state::*;
#[path = "app_actions.rs"]
mod actions;
#[path = "app_bridges.rs"]
mod bridges;
#[path = "app_daemon.rs"]
mod daemon;
#[path = "app_list_order.rs"]
mod list_order;
use list_order::ListReorderState;
#[path = "app_events.rs"]
mod events;
#[path = "app_focus.rs"]
mod focus;
#[path = "app_history.rs"]
mod history;
#[path = "app_host_events.rs"]
mod host_events;
#[cfg(test)]
#[path = "app_legacy_tests.rs"]
mod legacy_events;
#[path = "app_outbox.rs"]
mod outbox;
#[path = "app_sessions.rs"]
mod sessions;
#[path = "app_shared.rs"]
mod shared;
#[path = "app_surfaces.rs"]
mod surfaces;
#[path = "app_updates.rs"]
mod updates;
#[cfg(test)]
use updates::{DesktopUpdaterPlatform, GENERIC_UPDATE_ERROR_COPY, sanitize_update_error_copy};

use crate::chat_view::{ChatViewState, FailedSend};
use crate::computer_view::ComputerViewState;
use crate::icons::{self, lucide_icon};
use crate::inbox::InboxState;
use crate::palette::PaletteState;
use crate::sidebar::{InlineRenameState, RenameKeyOutcome, SidebarState};
use crate::slash_picker::SlashPickerState;
use crate::state::{
    ActiveModal, DaemonBroadcastEvent, HostConnectionState, HostStatusSnapshot, MainSurface,
    SharedAppStore, SharedChatOutbox, UiBridgeEvent, UpdateBridgeEvent, format_footprint,
    settings_visible_eq, update_footprint_if_changed,
};
use crate::table_modal::TableModalState;
use crate::terminal_pane::TerminalPaneState;
use crate::theme::{self, RADIUS_CHIP};
use crate::update_ui::{UpdateUiAction, UpdateUiState};
use gpui_kit::base::TestTextExt;
use gpui_kit::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ModifiersChangedEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Task, TestSupportExt, TitlebarOptions,
    Window, WindowBounds, WindowOptions, actions,
    component::{
        Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::{InputEvent, InputState, TextareaState},
        label::Label,
    },
    div,
    prelude::FluentBuilder,
    px, size,
};
use multibot_core::cache::{
    CacheKey, ChatCache, MAX_SESSION_CACHE_BYTES, ReconcileOutcome, SwitchToken,
};
use multibot_core::chat_scroll::{PendingScrollTarget, UnreadVisit};
use multibot_core::outbox::ChatOutbox;
use multibot_core::settings::{MAX_CHAT_FONT_SIZE_PT, MIN_CHAT_FONT_SIZE_PT};
use multibot_core::workspaces::{
    ReorderDirection, WorkspaceStore, WorkspaceView, canonical_session_key, now_unix_ms,
};
use multibot_core::zigshel_import::{
    import_zigshel_bundle_readonly, legacy_zigshel_dir, merge_zigshel_bundle,
};
use multibot_core::{
    DaemonConnection, DaemonTarget, FootprintSnapshot, MultibotSettings, SidebarMode,
    sample_self_footprint,
};
use multibot_gpu::{GpuRuntimeReport, read_gpu_report_file};
use multibot_proto::{
    AgentKind, BoardPulse, ChatMessage, ClientRequest, GitHubRepoSummary, MessageRole,
    ProactiveConfig, SearchHit, ServerEvent, SessionSummary,
};
use multibot_updater::{
    AtomicSwapper, CheckOutcome, DEFAULT_POLL_INTERVAL, DefaultFileSwapper, DefaultProcessLauncher,
    FileSwapper, ProcessLauncher, UpdateClient, UpdateClientConfig, UpdateState, UpdaterPlatform,
    build_restart_args, contains_forbidden_duration_wording, filter_preserved_cli_args,
    has_forbidden_control_or_bidi,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sysinfo::System;
use tokio::sync::{broadcast, mpsc, oneshot};

static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);

/// Sessions the desktop asks for at connect time. The daemon returns only chats something
/// still holds open, so this is headroom for a lot of live work, not the payload size.
const SESSION_LIST_LIMIT: usize = 500;

pub struct MultibotView {
    pub(crate) runtime: Arc<tokio::runtime::Runtime>,
    pub(crate) focus: ViewFocusState,
    pub(crate) settings: MultibotSettings,
    pub(crate) gpu_report: GpuRuntimeReport,
    pub(crate) footprint: FootprintSnapshot,
    pub(crate) footprint_label: String,
    pub(crate) main_surface: MainSurface,
    pub(crate) settings_tab: crate::settings::SettingsTab,
    /// Settings -> Workspaces selection, row menu, pending confirm and inspector inputs.
    pub(crate) settings_workspaces: crate::settings::workspaces::SettingsWorkspacesState,
    pub(crate) active_modal: ActiveModal,
    pub(crate) sidebar_state: SidebarState,
    pub(crate) inbox_state: InboxState,
    pub(crate) list_order: ListReorderState,
    pub(crate) palette_state: PaletteState,
    pub(crate) chat_state: ChatViewState,
    pub(crate) chat_messages: Entity<crate::chat_view::ChatMessagesView>,
    pub(crate) chat_image_cache: Entity<crate::chat_view::BoundedImageCache>,
    pub(crate) clear_chat_images: bool,
    pub(crate) update_ui: UpdateUiState,
    pub(crate) slash_picker_state: SlashPickerState,
    pub(crate) mention_picker_state: crate::mention_picker::MentionPickerState,
    pub(crate) table_modal_state: TableModalState,
    /// Whether this window has OS focus. Daemon events arrive without a `Window` to ask.
    pub(crate) window_active: bool,
    /// Dark-mode flag last applied to the native Windows title bar (gpui seeds it from the OS).
    #[cfg(target_os = "windows")]
    pub(crate) native_title_bar_dark: Option<bool>,
    /// Built-in native GPU terminal pane (`Alt+C`). Owns no PTY while closed.
    pub(crate) terminal: TerminalPaneState,
    #[cfg(any(windows, test))]
    pub(crate) browser: crate::browser_pane::DesktopBrowserPane,
    pub(crate) shell_host: crate::shell_host::ShellHost,
    /// Lazy-loaded Computer View pane (MBRU-7). Owns no webview while closed.
    pub(crate) computer: ComputerViewState,
    /// Computer View's share of the chat column and the live state of a divider drag.
    pub(crate) computer_split: crate::computer_view::ComputerSplitState,
    /// Last Computer View URL this window connected to, offered again on reopen. A
    /// remembered address never starts a browser on its own.
    pub(crate) last_computer_url: Option<crate::computer_view::SafeUrl>,
    /// Bumped by every Computer View connect and close, so a webview that finishes
    /// starting after the user moved on is dropped instead of installed.
    pub(crate) computer_connect_generation: u64,
    /// Computer View backends waiting to be dropped outside the `App` borrow.
    pub(crate) retired_computer_backends: crate::computer_view::RetiredBackends,
    /// Sessions that want Computer View open. The pane itself lives only while its own
    /// session is on screen, so leaving a session hides the pane but keeps this
    /// preference and returning to that session restores it (Hard Invariant #4).
    pub(crate) computer_open_sessions: HashSet<String>,
    pub(crate) connection: ViewConnectionState,
    pub(crate) selection: SessionSelectionState,
    pub(crate) history: TranscriptState,
    pub(crate) sync: ViewSyncState,
    pub(crate) _subscriptions: ViewSubscriptions,
    pub(crate) updater: UpdaterRuntimeState,
    pub(crate) outbox: ViewOutboxState,
    pub(crate) voice: crate::voice::VoiceState,
    /// Live voice call (`Alt+Shift+V`). It outlives session switches, unlike dictation.
    pub(crate) voice_call: crate::voice_call::VoiceCallState,
    pub(crate) inputs: ViewInputs,
    /// Open room, its thread and the room editor modal (MBRU-10).
    pub(crate) rooms: crate::rooms::RoomsViewState,
    /// Merged open browser sessions mirrored from `SharedAppStore` so palette rows can read them.
    pub(crate) shared_open_browsers: Vec<(String, Option<String>)>,
    /// Last `SharedAppStore::browser_close_all_seq` this window acted on.
    pub(crate) last_browser_close_all_seq: u64,
    pub(crate) notice: Option<String>,
}

/// The single-line board-pulse pill text shown beside the worker counter.
pub(crate) fn board_pulse_label(pulse: &BoardPulse) -> String {
    format!(
        "Open {} · Done {}/{}/{} · Loop {}",
        pulse.open,
        pulse.done_1h,
        pulse.done_3h,
        pulse.done_12h,
        if pulse.loop_armed { "on" } else { "off" }
    )
}

/// A stalled board stands out: work is open and nothing is watching it.
pub(crate) fn board_pulse_is_warning(pulse: &BoardPulse) -> bool {
    !pulse.loop_armed && pulse.open > 0
}

fn board_pulse_loop_line(pulse: &BoardPulse) -> String {
    if !pulse.loop_armed {
        return "Loop: off".to_string();
    }
    if pulse.loop_name.is_empty() && pulse.loop_every.is_empty() {
        return "Loop: armed".to_string();
    }
    let mut line = String::from("Loop: ");
    if pulse.loop_name.is_empty() {
        line.push_str("every ");
        line.push_str(&pulse.loop_every);
    } else {
        line.push_str(&pulse.loop_name);
        if !pulse.loop_every.is_empty() {
            line.push_str(" every ");
            line.push_str(&pulse.loop_every);
        }
    }
    line.push_str(" (armed)");
    line
}

/// Hover text for the proactive clock on Sidebar rows, Inbox rows and the chat header.
pub(crate) fn proactive_tooltip(config: &ProactiveConfig) -> String {
    let mut tooltip = match config.cadence_label().as_str() {
        "Daily" => "Proactive · daily".to_string(),
        label => format!("Proactive · every {label}"),
    };
    let goal = config.goal.trim();
    if !goal.is_empty() {
        tooltip.push_str("\nGoal: ");
        tooltip.push_str(goal);
    }
    tooltip
}

/// Hover breakdown for the board-pulse pill.
pub(crate) fn board_pulse_tooltip(pulse: &BoardPulse) -> String {
    let board = if pulse.board.is_empty() {
        "Board pulse".to_string()
    } else {
        format!("Board {}", pulse.board)
    };
    format!(
        "{board}\nOpen: {} (Todo {}, Doing {}, Review {}, Other {})\nDone (1h / 3h / 12h): {} / {} / {}\n{}",
        pulse.open,
        pulse.todo,
        pulse.doing,
        pulse.review,
        pulse.other,
        pulse.done_1h,
        pulse.done_3h,
        pulse.done_12h,
        board_pulse_loop_line(pulse)
    )
}

impl MultibotView {
    pub fn new(
        runtime: Arc<tokio::runtime::Runtime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<SharedAppStore>() {
            let loaded = MultibotSettings::load();
            SharedAppStore::init(cx, loaded);
        }

        let view_id = NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed);
        let (
            settings,
            sessions,
            workspace_store,
            palette_stats,
            unread_only,
            connected_host,
            connection_status,
            daemon_tx,
            mut daemon_event_rx,
            shared_chat_outbox,
            connection_gen,
            daemon_version,
            daemon_binary_hash,
            daemon_notice_seq,
            preserved_cli_args,
            update_action_tx,
            update_in_flight,
            update_last_release,
            update_state,
            update_notice_seq,
            persist_to_disk,
            revision,
        ) = {
            let store = cx.global_mut::<SharedAppStore>();
            if store.persist_to_disk
                && store.window_count == 0
                && should_backfill_zigshel_workspaces(
                    multibot_core::account::AccountSession::path().exists(),
                    crate::account::sidebar_sync_baseline_path().exists(),
                )
                && backfill_zigshel_workspaces(&mut store.workspace_store, &legacy_zigshel_dir())
            {
                let _ = crate::workspace_persistence::save(&store.workspace_store);
            }
            store.window_count = store.window_count.saturating_add(1);
            (
                store.settings.clone(),
                store.sessions.clone(),
                store.workspace_store.clone(),
                store.palette_stats.clone(),
                store.unread_only,
                store.connected_host.clone(),
                store.connection_status.clone(),
                store.daemon_tx.clone(),
                store.daemon_event_tx.subscribe(),
                store.shared_chat_outbox.clone(),
                store.connection_gen,
                store.daemon_version.clone(),
                store.daemon_binary_hash.clone(),
                store.daemon_notice_seq,
                store.preserved_cli_args.clone(),
                store.update_action_tx.clone(),
                store.update_in_flight,
                store.update_last_release.clone(),
                store.update_state.clone(),
                store.update_notice_seq,
                store.persist_to_disk,
                store.revision,
            )
        };
        let initial_chat_outbox = shared_chat_outbox
            .lock()
            .map(|s| s.outbox.clone())
            .unwrap_or_default();

        let gpu_report =
            read_gpu_report_file(&MultibotSettings::gpu_report_path()).unwrap_or_default();

        let mut sys = System::new();
        let footprint = sample_self_footprint(&mut sys);
        let footprint_label = format_footprint(&footprint);
        let mut last_footprint_label = footprint_label.clone();

        let prompt_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Message this session · Enter to send")
                .auto_grow(1, 10)
                .soft_wrap(true)
        });
        let shortcuts_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts..."));
        let shortcuts_search_sub = cx.subscribe(&shortcuts_search_input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let host_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("user@vps-host (or user@host:22)"));
        let local_projects_dir_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder("Default (~/projects, ~/Documents/GitHub)");
            input.set_value(
                settings.local_projects_dir.clone().unwrap_or_default(),
                window,
                cx,
            );
            input
        });
        let palette_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search sessions and commands..."));
        let settings_workspaces =
            crate::settings::workspaces::SettingsWorkspacesState::new(window, cx);

        let deepgram_key_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Deepgram API key");
            input.set_value(settings.voice.api_key.clone(), window, cx);
            input.set_masked(true, window, cx);
            input
        });
        let cohere_key_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Cohere API key");
            input.set_value(settings.voice.cohere_api_key.clone(), window, cx);
            input.set_masked(true, window, cx);
            input
        });
        let deepgram_language_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("en, de, en-US…");
            input.set_value(settings.voice.language.clone(), window, cx);
            input
        });

        let root_focus_handle = cx.focus_handle();
        window.focus(&root_focus_handle, cx);

        let sidebar_state = SidebarState {
            mode: settings.sidebar_mode,
            active_workspace_id: multibot_core::workspaces::ALL_WORKSPACES_ID.to_string(),
            recents_collapsed: workspace_store.recents_section_collapsed,
            unread_only,
            workspace_store,
            persist_to_disk,
            ..Default::default()
        };

        let palette_state = PaletteState {
            stats: palette_stats,
            persist_to_disk,
            ..Default::default()
        };

        let chat_state = ChatViewState {
            font_size_pt: settings
                .chat_font_size_pt
                .clamp(MIN_CHAT_FONT_SIZE_PT, MAX_CHAT_FONT_SIZE_PT),
            focus_handle: Some(cx.focus_handle()),
            ..Default::default()
        };

        let slash_picker_state = SlashPickerState {
            usage: settings.slash_command_usage.clone(),
            ..Default::default()
        };

        let mut update_ui = UpdateUiState {
            last_release: update_last_release,
            ..Default::default()
        };
        update_ui.set_update_state(update_state);

        // Observe SharedAppStore across OS windows (Ctrl+N) without triggering idle redraws.
        let mut reminder_wake_seq = cx.global::<SharedAppStore>().reminder_wake_seq;
        let mut account_status = cx.global::<SharedAppStore>().account.status.clone();
        let window_id = window.window_handle().window_id();
        let _shared_store_sub = cx.observe_global::<SharedAppStore>(move |this, cx| {
            this.sync_from_shared_store(cx);
            if let Some(key) = crate::system_notifications::take_pending_open(window_id, cx) {
                this.open_session_key_with_tracking(&key, false, cx);
                cx.notify();
            }
            let next_close_seq = cx.global::<SharedAppStore>().browser_close_all_seq;
            if next_close_seq > this.last_browser_close_all_seq {
                this.last_browser_close_all_seq = next_close_seq;
                this.close_local_browser_panes_on_close_all(cx);
            }
            let next_status = &cx.global::<SharedAppStore>().account.status;
            if account_status != *next_status {
                account_status = next_status.clone();
                cx.notify();
            }
            let next = cx.global::<SharedAppStore>().reminder_wake_seq;
            if reminder_wake_seq != next {
                reminder_wake_seq = next;
                cx.notify();
            }
        });
        // `System` follows the OS live; the observer only fires on an OS light/dark switch.
        let _appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            // gpui just repainted the title bar from the OS look; re-sync it on the next frame.
            #[cfg(target_os = "windows")]
            {
                this.native_title_bar_dark =
                    Some(gpui_kit::component::ThemeMode::from(window.appearance()).is_dark());
                cx.notify();
            }
            if this.settings.theme == multibot_core::ThemePreference::System {
                crate::theme::apply_theme_preference(
                    multibot_core::ThemePreference::System,
                    window.appearance(),
                    cx,
                );
            }
        });
        let _window_activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            this.window_activation_changed(window.is_window_active(), cx);
            if !window.is_window_active() {
                this.chat_state.stop_drag_selection();
                gpui_kit::base::TextSelection::end(window, cx);
            }
            this.restore_embedded_shell_focus(window, cx);
            // Also when the composer already has focus, so the cursor starts out visible.
            if this.should_enforce_chat_composer_focus(window, cx) {
                this.focus_chat_composer(window, cx);
            }
        });
        let _prompt_change_sub = cx.subscribe(&prompt_input, |this, input, event, cx| {
            if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                this.chat_state.last_composer_keystroke_at = Some(cx.background_executor().now());
                this.sync_slash_picker_from_composer(cx);
                if this.chat_state.pending_draft_content.is_none() {
                    let quoted_count = this.chat_state.quoted_snippets.len();
                    this.chat_state.quoted_snippets.retain(|snippet| {
                        input
                            .read(cx)
                            .tokens()
                            .iter()
                            .any(|span| span.token().id().as_ref() == snippet.token_id())
                    });
                    if this.chat_state.quoted_snippets.len() != quoted_count {
                        cx.notify();
                    }
                }
            }
            if matches!(event, gpui_kit::component::input::InputEvent::Change)
                && this.main_surface == MainSurface::Chat
                && !input.read(cx).value().is_empty()
            {
                this.follow_chat_from_composer(cx);
            }
        });
        let prompt_fh = prompt_input.read(cx).focus_handle(cx);
        let _prompt_focus_sub = cx.on_focus(&prompt_fh, window, |this, _window, cx| {
            if this.sidebar_state.rename.is_some()
                || this.sidebar_state.new_workspace_draft.is_some()
            {
                this.sidebar_state.rename = None;
                this.sidebar_state.new_workspace_draft = None;
                cx.notify();
            }
        });
        // Deferred, so the click that took the focus decides first whether it opened something
        // that keeps the keyboard.
        let _prompt_blur_sub = cx.on_blur(&prompt_fh, window, |_, window, cx| {
            let view = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = view.update(cx, |this, cx| this.enforce_chat_composer_focus(window, cx));
            });
        });
        let host_fh = host_input.read(cx).focus_handle(cx);
        let _host_focus_sub = cx.on_focus(&host_fh, window, |this, _window, cx| {
            if this.sidebar_state.rename.is_some()
                || this.sidebar_state.new_workspace_draft.is_some()
            {
                this.sidebar_state.rename = None;
                this.sidebar_state.new_workspace_draft = None;
                cx.notify();
            }
        });

        // Subscribe to App-scoped daemon ServerEvent broadcast (auto-cancelled on view drop -> zero leaks).
        let _daemon_event_task = cx.spawn(async move |this, cx| {
            loop {
                match daemon_event_rx.recv().await {
                    Ok(DaemonBroadcastEvent {
                        origin_view_id,
                        host_label,
                        is_older_page_hint,
                        event,
                    }) => {
                        if origin_view_id == view_id {
                            continue;
                        }
                        let res = this.update(cx, |view, cx| {
                            view.handle_daemon_server_event_with_hint(
                                &host_label,
                                event,
                                is_older_page_hint,
                                cx,
                            );
                        });
                        if res.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        // Decrement window_count cleanly when this window/view releases (no revision bump).
        // Only when the LAST window closes (`window_count == 0`) do we tear down the shared
        // App-scoped updater worker AND App-scoped daemon connection (`connection_shutdown_tx`
        // + `daemon_tx`) so closing Window 1 while Window 2 stays open keeps the connection live.
        cx.on_release(move |view, cx| {
            crate::workspace_persistence::flush();
            view.release_watched_session_on_close(cx);
            view.save_voice_call_transcript();
            view.clear_local_browser_panes();
            if cx.has_global::<SharedAppStore>() {
                view.capture_startup_view(cx);
                let view_id = view.sync.view_id;
                let store = cx.global_mut::<SharedAppStore>();
                if store.open_browser_sessions.remove(&view_id).is_some() {
                    store.bump_revision();
                }
                store.save_startup_snapshot();
                store.flush_startup_snapshot();
                store.system_notifications.forget_window(window_id);
                store.window_count = store.window_count.saturating_sub(1);
                if store.window_count == 0 {
                    store.update_action_tx = None;
                    store.update_poller_started = false;
                    store.update_in_flight = false;
                    store.host_connections.clear();
                    store.vps_bridge_machines.clear();
                    store.bridge_runtime = None;
                    store.rebuild_merged_sessions();
                    store.connection_shutdown_tx = None;
                    store.daemon_tx = None;
                    store.pending_older_page_before.clear();
                }
            }
        })
        .detach();

        let closing_view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let hidden = closing_view.update(cx, |view, cx| view.hide_to_tray(window, cx));
            !hidden.unwrap_or(false)
        });

        // Lightweight 5-second single-PID footprint refresh (zero GPU/CPU spin).
        // Hard Invariant #4: only update & call cx.notify() when formatted RAM/CPU text changes.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if this.upgrade().is_none() {
                    break;
                }
                let snap = sample_self_footprint(&mut sys);
                let next_label = format_footprint(&snap);
                if next_label == last_footprint_label {
                    continue;
                }
                last_footprint_label = next_label;
                let ok = this.update(cx, |view, cx| {
                    if update_footprint_if_changed(
                        &mut view.footprint,
                        &mut view.footprint_label,
                        snap,
                    ) {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        SharedAppStore::schedule_reminder_timer(cx);

        #[cfg(any(windows, test))]
        let browser =
            crate::browser_pane::DesktopBrowserPane::with_split_ratio(settings.browser_split_ratio);
        let computer_split =
            crate::computer_view::ComputerSplitState::with_ratio(settings.computer_split_ratio);
        #[cfg(target_os = "windows")]
        let native_title_bar_dark =
            Some(gpui_kit::component::ThemeMode::from(window.appearance()).is_dark());
        let parent = cx.entity();
        let chat_messages = cx.new(|cx| crate::chat_view::ChatMessagesView::new(parent, cx));
        let shared_open_browsers = cx
            .global::<SharedAppStore>()
            .merged_open_browser_sessions();
        let last_browser_close_all_seq = cx.global::<SharedAppStore>().browser_close_all_seq;
        let mut view = Self {
            window_active: window.is_window_active(),
            #[cfg(target_os = "windows")]
            native_title_bar_dark,
            runtime,
            focus: ViewFocusState {
                root_focus_handle,
                last_focus_layout_sig: None,
                settings_focus_handle: cx.focus_handle(),
                pending_focus_input: false,
            },
            settings,
            gpu_report,
            footprint,
            footprint_label,
            main_surface: MainSurface::Chat,
            settings_tab: crate::settings::SettingsTab::default(),
            settings_workspaces,
            active_modal: ActiveModal::None,
            sidebar_state,
            inbox_state: InboxState::default(),
            list_order: ListReorderState::default(),
            chat_image_cache: crate::chat_view::BoundedImageCache::new(cx),
            clear_chat_images: false,
            palette_state,
            chat_state,
            chat_messages,
            update_ui,
            slash_picker_state,
            mention_picker_state: Default::default(),
            table_modal_state: TableModalState::default(),
            terminal: TerminalPaneState::default(),
            #[cfg(any(windows, test))]
            browser,
            shell_host: crate::shell_host::ShellHost::default(),
            computer: ComputerViewState::default(),
            computer_split,
            last_computer_url: None,
            computer_connect_generation: 0,
            retired_computer_backends: Default::default(),
            computer_open_sessions: HashSet::new(),
            connection: ViewConnectionState {
                connected_host,
                connection_status,
                daemon_tx,
                sessions,
                host_sessions: cx.global::<SharedAppStore>().host_sessions.clone(),
                host_project_dirs: HashMap::new(),
                host_project_remotes: HashMap::new(),
                host_github_repos: HashMap::new(),
                host_cli_versions: cx.global::<SharedAppStore>().host_cli_versions.clone(),
                host_txs: cx
                    .global::<SharedAppStore>()
                    .host_connections
                    .iter()
                    .filter_map(|(h, c)| c.daemon_tx.clone().map(|tx| (h.clone(), tx)))
                    .collect(),
                host_statuses: cx.global::<SharedAppStore>().host_status_snapshots(),
                daemon_version,
                daemon_binary_hash,
            },
            selection: SessionSelectionState {
                selected_session_host: None,
                pending_spawn_host: None,
                pending_spawn_dir: None,
                pending_spawn_workspace_id: None,
                selected_session: None,
                watched_session: None,
                closed_sessions: Vec::new(),
                pending_spawn_open: false,
                last_dispatched_prompt: None,
            },
            history: TranscriptState {
                pending_sent_messages: HashMap::new(),
                next_local_message_id: 0,
                messages: Vec::new(),
                chat_cache: ChatCache::default(),
                active_switch_token: None,
                pending_switch_tokens: HashMap::new(),
                pending_older_page_before: HashMap::new(),
                auto_backfill_pages: 0,
                next_search_request_seq: 0,
                remote_search_request_id: None,
                remote_search_hits: Vec::new(),
                remote_search_truncated: false,
            },
            sync: ViewSyncState {
                view_id,
                last_synced_revision: revision,
                last_synced_connection_gen: connection_gen,
                last_synced_host_gens: cx
                    .global::<SharedAppStore>()
                    .host_connections
                    .iter()
                    .map(|(host, entry)| (host.clone(), entry.connection_gen))
                    .collect(),
                last_daemon_notice_seq: daemon_notice_seq,
                last_daemon_notice: None,
            },
            _subscriptions: ViewSubscriptions {
                _shared_store_sub,
                _prompt_focus_sub,
                _prompt_blur_sub,
                _prompt_change_sub,
                _window_activation_sub,
                _appearance_sub,
                _host_focus_sub,
                _daemon_event_task,
                _shortcuts_search_sub: shortcuts_search_sub,
            },
            updater: UpdaterRuntimeState {
                update_action_tx,
                preserved_cli_args,
                update_in_flight,
                last_update_notice_seq: update_notice_seq,
            },
            outbox: ViewOutboxState {
                shared_chat_outbox,
                chat_outbox: initial_chat_outbox,
                persist_outbox_to_disk: false,
                outbox_msg_map: HashMap::new(),
            },
            voice: crate::voice::VoiceState::default(),
            voice_call: Default::default(),
            inputs: ViewInputs {
                deepgram_key_input,
                cohere_key_input,
                deepgram_language_input,
                prompt_input,
                shortcuts_search_input,
                host_input,
                local_projects_dir_input,
                palette_input,
            },
            rooms: Default::default(),
            shared_open_browsers,
            last_browser_close_all_seq,
            notice: None,
        };
        view.restore_startup_view(cx);
        view.refresh_favicon_paths(cx);
        view.start_account_once(cx);
        view
    }

    /// Returns `true` when the floating top header bar is drawn for the current surface.
    /// The Inbox is keyboard-first: it hides the whole floating header (title pill and the
    /// Inbox / menu buttons) because the user already knows where they are.
    pub(crate) fn top_floating_bar_rendered(&self) -> bool {
        self.main_surface != MainSurface::Inbox
    }

    pub(crate) fn render_top_floating_bar(
        &self,
        title: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let header_rename_draft =
            if self.sidebar_state.mode != SidebarMode::Open && self.is_sidebar_rename_mounted() {
                self.sidebar_state
                    .rename
                    .as_ref()
                    .map(InlineRenameState::render_text)
            } else {
                None
            };
        // The live pills only sit beside the title, never beside the rename input.
        let show_pills = header_rename_draft.is_none();
        let board_pulse = if show_pills {
            self.selection
                .selected_session
                .as_ref()
                .and_then(|session| session.board_pulse.as_ref())
        } else {
            None
        };
        let proactive = self
            .selection
            .selected_session
            .as_ref()
            .filter(|_| show_pills)
            .and_then(SessionSummary::active_proactive);
        let worker_labels: Vec<String> = if show_pills {
            self.selection
                .selected_session
                .as_ref()
                .map(|session| {
                    session
                        .subworkers
                        .iter()
                        .map(|worker| worker.label.clone())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        h_flex()
            .w_full()
            .px_5()
            .pt_3()
            .pb_2()
            .items_start()
            .justify_between()
            .child(div().w(px(80.0)).flex_shrink_0())
            .child(
                gpui_kit::component::v_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .max_w_full()
                            .child(if let Some(draft) = header_rename_draft {
                                h_flex()
                                    .id("header-rename-input")
                                    .test_support()
                                    .h(px(32.0))
                                    .px_4()
                                    .items_center()
                                    .justify_center()
                                    .rounded(RADIUS_CHIP)
                                    .bg(theme::bg_surface())
                                    .border_1()
                                    .border_color(theme::accent_blue())
                                    .max_w_full()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .line_height(px(18.0))
                                            .text_center()
                                            .text_color(theme::text_primary())
                                            .child(draft),
                                    )
                            } else {
                                h_flex()
                                    .id("header-title-pill")
                                    .test_support()
                                    .h(px(32.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::bg_hover()))
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new("Show chat info")
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_chat_info(window, cx)
                                    }))
                                    .px_4()
                                    .items_center()
                                    .justify_center()
                                    .rounded(RADIUS_CHIP)
                                    .bg(theme::bg_surface())
                                    .border_1()
                                    .border_color(theme::border_subtle())
                                    .max_w_full()
                                    .when_some(
                                        self.selection.selected_session.as_ref().and_then(
                                            |session| {
                                                self.render_session_favicon_image(
                                                    &self.session_key_for(session),
                                                    "header",
                                                    16.0,
                                                )
                                            },
                                        ),
                                        |el, favicon| el.gap_2().child(favicon),
                                    )
                                    .child(
                                        div()
                                            .id("header-title-text")
                                            .test_support()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .line_height(px(18.0))
                                            .text_center()
                                            .text_color(theme::text_primary())
                                            .child(title.clone().test_text(title)),
                                    )
                            })
                            .when(!worker_labels.is_empty(), |el| {
                                let count = worker_labels.len();
                                let tooltip = format!(
                                    "{count} active {}\n{}",
                                    if count == 1 { "subworker" } else { "subworkers" },
                                    worker_labels.join("\n")
                                );
                                el.child(
                                    h_flex()
                                        .id("header-subworkers")
                                        .test_support()
                                        .h(px(32.0))
                                        .px_2p5()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1()
                                        .rounded(RADIUS_CHIP)
                                        .bg(theme::bg_surface())
                                        .border_1()
                                        .border_color(theme::border_subtle())
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                tooltip.clone(),
                                            )
                                            .build(window, cx)
                                        })
                                        .child(
                                            lucide_icon(icons::BOT, 13.0)
                                                .text_color(theme::text_muted()),
                                        )
                                        .child(
                                            Label::new(count.to_string())
                                                .text_xs()
                                                .text_color(theme::text_secondary()),
                                        ),
                                )
                            })
                            .when_some(proactive, |el, proactive| {
                                let tooltip =
                                    format!("{}\nClick to configure", proactive_tooltip(proactive));
                                el.child(
                                    h_flex()
                                        .id("header-proactive")
                                        .test_support()
                                        .h(px(32.0))
                                        .px_2p5()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1()
                                        .rounded(RADIUS_CHIP)
                                        .bg(theme::bg_surface())
                                        .border_1()
                                        .border_color(theme::border_subtle())
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme::bg_hover()))
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                tooltip.clone(),
                                            )
                                            .build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_proactive_picker(Some(window), cx);
                                        }))
                                        .child(
                                            lucide_icon(icons::CLOCK, 12.0)
                                                .text_color(theme::text_muted()),
                                        )
                                        .child(
                                            Label::new(proactive.cadence_label())
                                                .text_xs()
                                                .text_color(theme::text_secondary()),
                                        ),
                                )
                            })
                            .when_some(board_pulse, |el, pulse| {
                                let warning = board_pulse_is_warning(pulse);
                                let label = board_pulse_label(pulse);
                                let tooltip = board_pulse_tooltip(pulse);
                                let (border, text) = if warning {
                                    (theme::accent_amber(), theme::accent_amber())
                                } else {
                                    (theme::border_subtle(), theme::text_secondary())
                                };
                                el.child(
                                    h_flex()
                                        .id("header-board-pulse")
                                        .test_support()
                                        .h(px(32.0))
                                        .px_3()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1p5()
                                        .rounded(RADIUS_CHIP)
                                        .bg(theme::bg_surface())
                                        .border_1()
                                        .border_color(border)
                                        .aria_value(if warning { "warning" } else { "normal" })
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                tooltip.clone(),
                                            )
                                            .build(window, cx)
                                        })
                                        .child(
                                            Label::new(label)
                                                .text_xs()
                                                .text_color(text),
                                        ),
                                )
                            }),
                    )
                    .when_some(self.render_update_pill(cx), |el, pill| el.child(pill)),
            )
            .child(
                h_flex()
                    .w(px(80.0))
                    .flex_shrink_0()
                    .justify_end()
                    .items_center()
                    .gap_1p5()
                    .child({
                        Button::new("toggle-inbox")
                            .small()
                            .size(px(32.0))
                            .rounded(RADIUS_CHIP)
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    // Custom uses color for borders in every state.
                                    .color(theme::border_subtle())
                                    .foreground(theme::text_primary())
                                    .hover(theme::bg_hover())
                                    .active(theme::bg_active_row()),
                            )
                            .bg(theme::bg_surface())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .icon(lucide_icon(icons::INBOX, 16.0))
                            .accessibility_label("Inbox")
                            .tooltip(crate::icons::shortcut_tooltip("Inbox", "inbox.open"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_inbox_first_split(window, cx);
                            }))
                    })
                    .child(
                        Button::new("chat-menu")
                            .small()
                            .size(px(32.0))
                            .rounded(RADIUS_CHIP)
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(theme::border_subtle())
                                    .foreground(theme::text_primary())
                                    .hover(theme::bg_hover())
                                    .active(theme::bg_active_row()),
                            )
                            .bg(theme::bg_surface())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .icon(lucide_icon(icons::MORE_HORIZONTAL, 16.0))
                            .accessibility_label("Chat menu")
                            .tooltip(crate::icons::shortcut_tooltip("Chat menu", "palette.open"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(session) = &this.selection.selected_session {
                                    this.open_palette_tab_context(
                                        this.session_key_for(session),
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.open_palette(window, cx);
                                }
                            })),
                    ),
            )
    }
}

impl Render for MultibotView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.chat_state.render_count += 1;
        }
        #[cfg(target_os = "windows")]
        crate::theme::sync_native_title_bar(window, &mut self.native_title_bar_dark);
        // Surface transitions tear the Computer View down without a `Context`.
        self.release_retired_computer_backends(cx);
        // Transitions may lack a Window; clear here so drop_image includes this window's atlas.
        if std::mem::take(&mut self.clear_chat_images) {
            self.chat_image_cache
                .update(cx, |cache, cx| cache.clear(Some(window), cx));
        }
        self.sync_list_order_context(cx);
        self.apply_pending_draft(window, cx);
        self.apply_pending_composer_restore(window, cx);
        self.sync_settings_workspace_inputs(window, cx);
        self.sync_settings_browser_profile_cache();
        self.sync_room_placeholder(window, cx);
        self.sync_busy_dots_timer(cx);
        if window.is_window_active() {
            self.capture_startup_view(cx);
        }
        crate::system_notifications::set_viewed_session(
            window.window_handle().window_id(),
            self.viewed_session_key(),
            cx,
        );
        if self.active_modal == ActiveModal::None
            && (self.sidebar_state.rename.is_some()
                || self.sidebar_state.new_workspace_draft.is_some())
            && (self
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self.host_settings_input_focused(window, cx))
        {
            self.sidebar_state.rename = None;
            self.sidebar_state.new_workspace_draft = None;
        }
        // Computer View belongs to the session that opened it: leaving that session hides
        // the pane without forgetting the preference, and returning reopens it. Runs even
        // while the pane is closed so a returning session is restored on this frame, and
        // before the docked browser pane so that pane sees the settled state below.
        if self.main_surface == MainSurface::Chat {
            self.sync_computer_view_session(window, cx);
        }
        #[cfg(windows)]
        self.sync_browser_pane(window, cx);
        self.sync_embedded_shell(window, cx);
        self.reconcile_queued_focus(window, cx);
        let current_sig = self.focus_layout_signature();
        let prev_sig = self
            .focus
            .last_focus_layout_sig
            .replace(current_sig.clone());
        let layout_changed = prev_sig.as_ref().is_some_and(|prev| prev != &current_sig);
        if self.active_modal == ActiveModal::Shortcuts
            && prev_sig
                .as_ref()
                .is_none_or(|prev| prev.active_modal != ActiveModal::Shortcuts)
        {
            self.inputs
                .shortcuts_search_input
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.focus_active_surface_default(window, cx);
        }
        self.apply_pending_focus(window, cx);
        let stale_sidebar_focus = self.active_modal == ActiveModal::None
            && !self.table_modal_state.is_open()
            && (!self.is_sidebar_inline_edit_mounted() || self.has_mounted_chat_overlay())
            && self
                .sidebar_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window));
        if self.has_focused_unmounted_child(window, cx)
            || stale_sidebar_focus
            || (layout_changed
                && (!self.is_focused_on_mounted_known_handle(window, cx)
                    || window.focused(cx).is_none()))
        {
            self.focus_active_surface_default(window, cx);
        }
        self.enforce_chat_composer_focus(window, cx);
        #[cfg(windows)]
        let browser_pane = self.render_browser_pane(cx);
        let root = div()
            .id("multibot-root")
            .track_focus(&self.focus.root_focus_handle)
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.shell_host.focus_parent();
                    // A click inside the Computer View webview never reaches GPUI, and a
                    // click anywhere in the chrome does. That is exactly when Win32 focus
                    // must come back from the WebView2 child window.
                    if this.computer.is_open() {
                        this.restore_parent_window_focus(window);
                    }
                }),
            )
            .relative()
            .size_full()
            .bg(theme::bg_canvas())
            .text_color(theme::text_primary());
        self.register_actions(root, cx)
            .child(
                h_flex()
                    .size_full()
                    .when(self.sidebar_rendered(), |el| {
                        el.child(self.render_sidebar(cx))
                    })
                    .child({
                        let surface = match self.main_surface {
                            MainSurface::Chat if self.rooms.open.is_some() => {
                                self.render_room_panel(cx).into_any_element()
                            }
                            MainSurface::Chat
                                if self.selection.selected_session.as_ref().is_some_and(|s| {
                                    s.agent == AgentKind::Shell && !s.archived
                                }) =>
                            {
                                self.render_shell_panel(cx).into_any_element()
                            }
                            MainSurface::Chat => {
                                self.render_chat_panel(window, cx).into_any_element()
                            }
                            MainSurface::Inbox => self.render_inbox_panel(cx).into_any_element(),
                            MainSurface::Settings => {
                                self.render_chat_panel(window, cx).into_any_element()
                            }
                        };
                        #[cfg(windows)]
                        let surface = if let Some(pane) = browser_pane {
                            self.render_chat_browser_split(surface, pane, cx)
                        } else {
                            surface
                        };
                        // Slice 5 — Computer View docks as a draggable right-hand split.
                        // A closed pane returns `None`, so it mounts no wrapper, no divider
                        // and no layout node (Hard Invariant #4).
                        if self.main_surface == MainSurface::Chat {
                            if let Some(pane) = self.render_computer_view(cx) {
                                self.render_chat_computer_split(surface, pane, cx)
                            } else {
                                surface
                            }
                        } else {
                            surface
                        }
                    }),
            )
            .when(self.main_surface == MainSurface::Settings, |el| {
                el.child(self.render_settings_panel(cx))
            })
            .when_some(self.render_voice_call_overlay(cx), |el, overlay| {
                el.child(overlay)
            })
            .when(self.active_modal == ActiveModal::Palette, |el| {
                el.child(self.render_palette_modal(cx))
            })
            .when(self.active_modal == ActiveModal::Shortcuts, |el| {
                el.child(self.render_shortcuts_modal(cx))
            })
            .when(self.active_modal == ActiveModal::Changelog, |el| {
                el.child(self.render_changelog_modal(cx))
            })
            .when(self.active_modal == ActiveModal::ChatInfo, |el| {
                el.child(self.render_chat_info(cx))
            })
            .when(self.active_modal == ActiveModal::RoomEditor, |el| {
                el.child(self.render_room_editor(cx))
            })
            .when_some(self.render_table_modal(cx), |el, modal| el.child(modal))
            .when_some(self.render_image_viewer(window, cx), |el, modal| {
                el.child(modal)
            })
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
pub(crate) mod tests;
