use super::*;
use multibot_core::workspaces::SmartSection;

impl MultibotView {
    pub(crate) fn build_palette_command_catalog(&self, now_ms: i64) -> Vec<PaletteCommandSpec> {
        let session_target = self
            .palette_state
            .mode
            .target_session_key()
            .map(str::to_string)
            .or_else(|| {
                self.selection
                    .selected_session
                    .as_ref()
                    .map(|s| self.session_key_for(s))
            });
        let move_session_target = session_target
            .clone()
            .or_else(|| self.target_triage_session_key());
        let proactive_state = session_target
            .as_deref()
            .and_then(|key| self.find_session_by_key(key))
            .and_then(|session| session.proactive)
            .filter(|config| config.enabled)
            .map(|config| format!("On · {}", config.cadence_label()))
            .unwrap_or_default();
        let open_browser_count = self.all_open_browser_sessions().len();
        let has_renamable_workspaces = !self
            .sidebar_state
            .workspace_store
            .renamable_workspaces()
            .is_empty();
        let smart_sections = self.settings.all_sidebar_smart_sections_config();
        let mut cmds = vec![
            // Sessions — `"pal-cmd-inbox"` MUST remain first safe item so empty-query open
            // keeps it at the top of the 520px palette viewport (`app.rs` headless test contract).
            PaletteCommandSpec {
                id: "pal-cmd-permission-mode".into(),
                label: "Session: Change permission mode".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: ["permission", "yolo", "bypass", "full access", "approval"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-inbox".into(),
                label: "View: Inbox".into(),
                chord: "Alt+I".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec![
                    "inbox".into(),
                    "messages".into(),
                    "open cross-workspace inbox".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-proactive-mode".into(),
                label: "Session: Proactive mode".into(),
                chord: proactive_state,
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: [
                    "proactive",
                    "grokbot",
                    "grok bot",
                    "dots",
                    "duet",
                    "autonomous",
                    "autopilot",
                    "schedule",
                    "heartbeat",
                    "always on",
                    "watch",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-force-send".into(),
                label: "Force Send Queued Message".into(),
                chord: multibot_keys::by_id("chat.force_send")
                    .unwrap()
                    .display
                    .into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["interrupt".into(), "send now".into(), "queue".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-switch-provider".into(),
                label: "Session: Switch provider / harness".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: [
                    "switch provider",
                    "switch harness",
                    "claude",
                    "codex",
                    "antigravity",
                    "pi",
                    "cursor",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-restart-session".into(),
                label: "Session: Restart session".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: [
                    "restart",
                    "fresh",
                    "reset",
                    "reload skills",
                    "continue fresh",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-server-shells".into(),
                label: "Server shells".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: [
                    "tmux",
                    "shells",
                    "detached",
                    "unattached",
                    "kill shell",
                    "recover shells",
                    "server shells",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-rename".into(),
                label: "Rename session".into(),
                chord: "F2".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["title".into(), "edit name".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-favorite".into(),
                label: "Favorite / unfavorite session".into(),
                chord: "Alt+S".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["star".into(), "unstar".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-pin".into(),
                label: "Pin / unpin session to top".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["pin".into(), "unpin".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-mark-unread".into(),
                label: "Toggle read / unread".into(),
                chord: "Alt+U".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["unread".into(), "mark read".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-remind".into(),
                label: "Hibernate".into(),
                chord: "Alt+H".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["reminder".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-waiting".into(),
                label: "Done".into(),
                chord: "Alt+E".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["waiting".into(), "snooze session".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-undo-waiting".into(),
                label: "Undo last Done".into(),
                chord: "Alt+Z".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["restore waiting".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-interrupt".into(),
                label: "Session: Interrupt active turn".into(),
                chord: "Esc".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["stop".into(), "cancel turn".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-spawn-claude".into(),
                label: "Session: New Claude session".into(),
                chord: "Ctrl+T".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["new claude".into(), "spawn claude".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-spawn-codex".into(),
                label: "Session: New Codex session".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["new codex".into(), "spawn codex".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-spawn-antigravity".into(),
                label: "Session: New Antigravity session".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["new agy".into(), "spawn agy".into(), "antigravity".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-spawn-pi".into(),
                label: "Session: New Pi session".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["new pi".into(), "spawn pi".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-spawn-shell".into(),
                label: "Session: New Shell session".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec![
                    "new shell".into(),
                    "spawn shell".into(),
                    "tmux".into(),
                    "terminal".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-unarchive-session".into(),
                label: "Reactivate".into(),
                chord: "Ctrl+Shift+T".into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["restore".into(), "reopen".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-inbox-exclude".into(),
                label: "Inbox: Never show / show again".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["mute inbox".into(), "exclude".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "session.delete".into(),
                label: "Dissolve".into(),
                chord: "Ctrl+Shift+W".into(),
                category: PaletteCategory::Sessions,
                destructive: true,
                aliases: vec![
                    "close session".into(),
                    "remove session".into(),
                    "delete session".into(),
                ],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-archive-session".into(),
                label: "Move to Inbox".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["archive".into()],
                tab_context: true,
                global: true,
            },
            // Workspaces and windows
            PaletteCommandSpec {
                id: "pal-cmd-workspaces".into(),
                label: "Workspaces".into(),
                chord: "Alt+Shift+W".into(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["switch workspace".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-starred".into(),
                label: "Switch to Starred workspace".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["starred".into(), "favorites".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-proactive".into(),
                label: "Switch to Proactive view".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: ["proactive", "scheduled", "grokbot", "dots", "duet"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-all".into(),
                label: "Switch to All workspace".into(),
                chord: "Alt+1".into(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec![
                    "all sessions".into(),
                    "all chats".into(),
                    "all workspace".into(),
                    "flat list".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-new".into(),
                label: "New workspace".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["create workspace".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-move-ws-picker".into(),
                label: "Move to workspace…".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: [
                    "move session",
                    "assign workspace",
                    "change workspace",
                    "move to workspace",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                tab_context: true,
                global: move_session_target.is_some(),
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-rename".into(),
                label: "Rename workspace".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec![
                    "edit workspace name".into(),
                    "rename active workspace".into(),
                ],
                tab_context: false,
                global: has_renamable_workspaces,
            },
            PaletteCommandSpec {
                id: "pal-cmd-window".into(),
                label: "New Multibot Window".into(),
                chord: "Ctrl+N".into(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["window".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-snooze".into(),
                label: "Hibernate workspace…".into(),
                chord: "Ctrl+Shift+Y".into(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec![
                    "snooze".into(),
                    "hibernate workspace".into(),
                    "snooze workspace".into(),
                    "sleep workspace".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "workspace.dissolve".into(),
                label: "Dissolve workspace".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: true,
                aliases: vec!["stop workspace agents".into()],
                tab_context: false,
                global: self.favicon_workspace_target().is_some(),
            },
            PaletteCommandSpec {
                id: "workspace.delete".into(),
                label: "Delete workspace".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: true,
                aliases: vec!["remove workspace".into()],
                tab_context: false,
                global: !self
                    .sidebar_state
                    .workspace_store
                    .real_workspaces()
                    .is_empty(),
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-archive".into(),
                label: "Archive workspace".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["hide workspace".into(), "archive".into()],
                tab_context: false,
                global: !self
                    .sidebar_state
                    .workspace_store
                    .real_workspaces()
                    .is_empty(),
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-restore".into(),
                label: "Restore archived workspace…".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["unarchive workspace".into(), "archived workspaces".into()],
                tab_context: false,
                global: self
                    .sidebar_state
                    .workspace_store
                    .workspaces
                    .iter()
                    .any(|w| w.archived),
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-move-up".into(),
                label: "Move workspace up".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["reorder workspace".into(), "workspace order".into()],
                tab_context: false,
                global: self
                    .workspace_order_index(&self.sidebar_state.active_workspace_id)
                    .is_some_and(|index| index > 0),
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-move-down".into(),
                label: "Move workspace down".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec!["reorder workspace".into(), "workspace order".into()],
                tab_context: false,
                global: self
                    .workspace_order_index(&self.sidebar_state.active_workspace_id)
                    .is_some_and(|index| {
                        index + 1 < self.sidebar_state.workspace_store.real_workspaces().len()
                    }),
            },
            PaletteCommandSpec {
                id: "pal-cmd-ws-reorder".into(),
                label: "Reorder workspaces…".into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec![
                    "sort workspaces".into(),
                    "workspace order".into(),
                    "move workspace".into(),
                ],
                tab_context: false,
                global: self.sidebar_state.workspace_store.real_workspaces().len() > 1,
            },
            // Sidebar and tabs
            PaletteCommandSpec {
                id: "pal-cmd-sidebar".into(),
                label: "Cycle Sidebar".into(),
                chord: "Ctrl+Shift+B".into(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec!["toggle sidebar".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-sidebar-open".into(),
                label: "Expand Sidebar".into(),
                chord: String::new(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec!["show sidebar".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-sidebar-rail".into(),
                label: "Collapse Sidebar to Rail".into(),
                chord: String::new(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec!["rail".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-sidebar-hide".into(),
                label: "Hide Sidebar".into(),
                chord: String::new(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec![],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-unread-only".into(),
                label: "Toggle Unread-Only Filter".into(),
                chord: "Ctrl+Shift+U".into(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec!["unread filter".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-group-toggle".into(),
                label: "Collapse / expand session group".into(),
                chord: "Ctrl+G".into(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec![
                    "group".into(),
                    "collapse group".into(),
                    "expand group".into(),
                ],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-group-rename".into(),
                label: "Rename group".into(),
                chord: String::new(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec!["rename session group".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-group-assign".into(),
                label: "Add / remove session from group".into(),
                chord: String::new(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec!["group".into(), "ungroup".into(), "new group".into()],
                tab_context: true,
                global: move_session_target.is_some(),
            },
            // Look and settings
            PaletteCommandSpec {
                id: "pal-cmd-account-sign-in".into(),
                label: "Account: Sign in to Multibot".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["login".into(), "account".into(), "deepgram".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-account-sign-out".into(),
                label: "Account: Sign out".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: true,
                aliases: vec!["logout".into(), "account".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-settings".into(),
                label: "Open Settings".into(),
                chord: "Ctrl+,".into(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["preferences".into(), "gpu".into()],
                tab_context: false,
                global: true,
            },
            // Themes live only here: no toggle button anywhere in the window chrome.
            PaletteCommandSpec {
                id: "pal-cmd-theme-day".into(),
                label: "Theme: Day (Alabaster Paper)".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: ["theme", "light mode", "light theme", "alabaster", "paper"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-theme-night".into(),
                label: "Theme: Night (Obsidian OLED)".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: ["theme", "dark mode", "dark theme", "obsidian", "oled"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-theme-system".into(),
                label: "Theme: System".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: ["theme", "follow os", "auto theme", "appearance"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-keep-in-tray".into(),
                label: "Keep running in tray".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: ["system tray", "minimize to tray", "background"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-usage-limits".into(),
                label: "Usage limits".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: ["quota", "subscription", "5-hour", "weekly", "rate limit"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-fold-updates".into(),
                label: "Fold old background updates".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["collapse status replies".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-sidebar-groups".into(),
                label: "Show sidebar groups".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec![
                    "hide groups".into(),
                    "ungroup".into(),
                    "flat list".into(),
                    "grouping".into(),
                    "sidebar groups".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-all-smart-sections".into(),
                label: if self.settings.all_sidebar_smart_sections {
                    "Smart sections in All: On"
                } else {
                    "Smart sections in All: Off"
                }
                .into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["auto sections".into(), "split all sidebar".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-smart-section-unread".into(),
                label: if smart_sections.shows(SmartSection::Unread) {
                    "Smart section: Unread: On"
                } else {
                    "Smart section: Unread: Off"
                }
                .into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["unread section".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-smart-section-proactive".into(),
                label: if smart_sections.shows(SmartSection::Proactive) {
                    "Smart section: Proactive: On"
                } else {
                    "Smart section: Proactive: Off"
                }
                .into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["proactive section".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-smart-section-idle".into(),
                label: if smart_sections.shows(SmartSection::Idle) {
                    "Smart section: Idle (24h+): On"
                } else {
                    "Smart section: Idle (24h+): Off"
                }
                .into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["idle section".into(), "sleeping chats".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-quit".into(),
                label: "Quit Multibot".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["exit".into(), "close app".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-shortcuts".into(),
                label: "Show Keyboard Shortcuts".into(),
                chord: "F1".into(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["keys".into(), "help".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-hosts".into(),
                label: "Connect Host / Switch Host".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec![
                    "connect".into(),
                    "ssh".into(),
                    "hosts".into(),
                    "local".into(),
                ],
                tab_context: false,
                global: true,
            },
            // Debug and repair
            PaletteCommandSpec {
                id: "pal-cmd-chat-info".into(),
                label: "Chat: Chat info".into(),
                chord: String::new(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: [
                    "chat info",
                    "session info",
                    "working directory",
                    "cwd",
                    "model",
                    "context window",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-copy-id".into(),
                label: "Copy Chat ID".into(),
                chord: String::new(),
                category: PaletteCategory::DebugAndRepair,
                destructive: false,
                aliases: vec!["session id".into()],
                tab_context: true,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-refresh".into(),
                label: "Refresh Sessions".into(),
                chord: "Ctrl+Shift+R".into(),
                category: PaletteCategory::DebugAndRepair,
                destructive: false,
                aliases: vec!["reload".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-dictation".into(),
                label: "Chat View: Toggle Dictation".into(),
                chord: "Ctrl+Shift+Space".into(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec![
                    "voice".into(),
                    "microphone".into(),
                    "deepgram".into(),
                    "cohere".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-voice-call".into(),
                label: "Start / End Voice Call".into(),
                chord: multibot_keys::by_id("voice.call_toggle")
                    .unwrap()
                    .display
                    .into(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec![
                    "voice".into(),
                    "call".into(),
                    "phone".into(),
                    "talk".into(),
                    "hang up".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-fullwidth".into(),
                label: "Toggle Full-Width".into(),
                chord: "Ctrl+Shift+F".into(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec!["fullscreen".into(), "shell".into()],
                tab_context: false,
                global: true,
            },
            // Terminal (Slice 5)
            PaletteCommandSpec {
                id: "pal-cmd-toggle-terminal".into(),
                label: "Toggle Terminal".into(),
                chord: "Alt+C".into(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: vec![
                    "terminal".into(),
                    "shell".into(),
                    "ssh".into(),
                    "console".into(),
                ],
                tab_context: false,
                global: true,
            },
            // Computer View (Slice 5, MBRU-7): no dedicated chord by design
            PaletteCommandSpec {
                id: "pal-cmd-toggle-computer-view".into(),
                label: "Toggle Computer View".into(),
                chord: String::new(),
                category: PaletteCategory::LookAndSettings,
                destructive: false,
                aliases: vec![
                    "computer".into(),
                    "vnc".into(),
                    "novnc".into(),
                    "desktop".into(),
                    "remote screen".into(),
                    "preview".into(),
                ],
                // Reachable from Ctrl+K everywhere and from the chat `...` menu, which
                // opens the palette in tab context.
                tab_context: true,
                global: true,
            },
            // Docked browser pane
            PaletteCommandSpec {
                id: "pal-browser-google-signin".into(),
                label: "Browser: Sign in to Google".into(),
                chord: "".into(),
                category: PaletteCategory::Browser,
                destructive: false,
                aliases: vec!["chrome sync".into(), "google account".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-browser-toggle".into(),
                label: "Toggle Browser Pane".into(),
                chord: "Alt+A".into(),
                category: PaletteCategory::Browser,
                destructive: false,
                aliases: vec!["browser".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-browser-swap".into(),
                label: "Jump Focus Between Composer and Browser".into(),
                chord: "Alt+Q".into(),
                category: PaletteCategory::Browser,
                destructive: false,
                aliases: vec![],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-browser-close-all".into(),
                label: if open_browser_count > 0 {
                    format!("Browser: Close all browser windows ({open_browser_count})")
                } else {
                    "Browser: Close all browser windows".into()
                },
                chord: String::new(),
                category: PaletteCategory::Browser,
                destructive: false,
                aliases: vec![
                    "close all browsers".into(),
                    "close browser windows".into(),
                    "kill browsers".into(),
                    "stop browsers".into(),
                ],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-browser-open-sessions".into(),
                label: if open_browser_count > 0 {
                    format!("Browser: Open browser sessions ({open_browser_count})")
                } else {
                    "Browser: Open browser sessions".into()
                },
                chord: String::new(),
                category: PaletteCategory::Browser,
                destructive: false,
                aliases: vec![
                    "open browsers".into(),
                    "browser sessions".into(),
                    "active browsers".into(),
                    "list browsers".into(),
                ],
                tab_context: false,
                global: true,
            },
            // Account and usage
            PaletteCommandSpec {
                id: "pal-cmd-usage".into(),
                label: "Show Footprint & Status".into(),
                chord: "Ctrl+Shift+G".into(),
                category: PaletteCategory::AccountAndUsage,
                destructive: false,
                aliases: vec!["memory".into(), "ram".into()],
                tab_context: false,
                global: true,
            },
            // Chat View
            PaletteCommandSpec {
                id: "pal-cmd-reply-message".into(),
                label: "Reply to message".into(),
                chord: String::new(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: vec![],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-copy-message".into(),
                label: "Copy message".into(),
                chord: String::new(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: vec![],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-copy-code".into(),
                label: "Copy Latest Code Block".into(),
                chord: "Ctrl+Shift+D".into(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: vec!["code".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-expand-table".into(),
                label: "Expand Table".into(),
                chord: String::new(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: vec!["table".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-toggle-tools".into(),
                label: if self.show_tool_calls() {
                    "Chat: Hide tool calls"
                } else {
                    "Chat: Show tool calls"
                }
                .into(),
                chord: String::new(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: vec!["tools".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-toggle-todos".into(),
                label: "Toggle Todo List".into(),
                chord: String::new(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: vec!["todos".into()],
                tab_context: false,
                global: true,
            },
            PaletteCommandSpec {
                id: "pal-cmd-load-older".into(),
                label: "Chat: Load older history".into(),
                chord: String::new(),
                category: PaletteCategory::ChatView,
                destructive: false,
                aliases: vec!["older".into(), "more history".into(), "paginate".into()],
                tab_context: false,
                global: true,
            },
        ];
        for (id, label, chord) in [
            ("pal-view-done", "View: Done", "Alt+Shift+E"),
            ("pal-view-hibernated", "View: Hibernated", "Alt+Shift+H"),
            ("pal-view-dissolved", "View: Dissolved", "Alt+Shift+D"),
        ] {
            cmds.push(PaletteCommandSpec {
                id: id.into(),
                label: label.into(),
                chord: chord.into(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec![],
                tab_context: false,
                global: true,
            });
        }

        // Forks the open chat, whose history this window holds, so a right-clicked row is no target.
        if self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|session| session.agent != AgentKind::Shell)
        {
            cmds.push(PaletteCommandSpec {
                id: "pal-cmd-fork-chat".into(),
                label: "Fork chat".into(),
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                aliases: vec!["/fork".into()],
                tab_context: false,
                global: true,
            });
        }

        // Listed only for a chat that has a CLI to open, but also while its turn is still
        // running, so running it can say why it has to wait.
        if self.active_cli_resume().is_some() {
            cmds.push(PaletteCommandSpec {
                id: "pal-cmd-terminal-open-cli".into(),
                label: "Terminal: Open session in CLI".into(),
                chord: String::new(),
                category: PaletteCategory::SidebarAndTabs,
                destructive: false,
                aliases: ["open in cli", "cli", "resume cli", "tui", "attach cli"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                tab_context: false,
                global: true,
            });
        }

        let workspace_target = self.favicon_workspace_target();
        let store = &self.sidebar_state.workspace_store;
        let target_workspace = workspace_target
            .as_deref()
            .and_then(|id| store.workspace_by_id(id));
        // Same target the command runs on: an open Room has no selected session.
        let favicon_session_target = self
            .palette_state
            .mode
            .target_session_key()
            .map(str::to_string)
            .or_else(|| self.active_sidebar_item_key());
        let room_target = favicon_session_target
            .as_deref()
            .is_some_and(multibot_core::workspaces::is_room_session_key);
        for (id, label, available) in [
            (
                "pal-cmd-set-session-favicon",
                if room_target {
                    "Set room icon..."
                } else {
                    "Set session favicon..."
                }
                .to_string(),
                favicon_session_target.is_some(),
            ),
            (
                "pal-cmd-clear-session-favicon",
                if room_target {
                    "Clear room icon"
                } else {
                    "Clear session favicon"
                }
                .to_string(),
                favicon_session_target
                    .as_ref()
                    .and_then(|k| store.session_meta.get(k))
                    .is_some_and(|m| m.favicon.is_some()),
            ),
            (
                "pal-cmd-set-workspace-favicon",
                target_workspace
                    .map(|ws| format!("Set favicon for workspace: {}...", ws.name))
                    .unwrap_or_else(|| "Set workspace favicon...".into()),
                target_workspace.is_some() || !store.real_workspaces().is_empty(),
            ),
            (
                "pal-cmd-clear-workspace-favicon",
                target_workspace
                    .map(|ws| format!("Clear favicon for workspace: {}", ws.name))
                    .unwrap_or_else(|| "Clear workspace favicon...".into()),
                target_workspace
                    .map(|w| w.favicon.is_some())
                    .unwrap_or_else(|| store.real_workspaces().iter().any(|w| w.favicon.is_some())),
            ),
        ] {
            if available {
                cmds.push(PaletteCommandSpec {
                    id: id.into(),
                    label,
                    chord: String::new(),
                    category: PaletteCategory::Sessions,
                    destructive: false,
                    aliases: vec![
                        "icon".into(),
                        "image".into(),
                        "workspace favicon".into(),
                        "favicon".into(),
                    ],
                    tab_context: true,
                    global: true,
                });
            }
        }
        cmds.push(PaletteCommandSpec {
            id: "pal-cmd-ws-folders".into(),
            label: "Manage workspace folders…".into(),
            chord: String::new(),
            category: PaletteCategory::WorkspacesAndWindows,
            destructive: false,
            aliases: [
                "add folder",
                "repo folders",
                "workspace directories",
                "bind folder",
                "auto sort",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            tab_context: false,
            global: !store.real_workspaces().is_empty(),
        });

        // Dynamic "Wake <ws>" commands for hibernated workspaces; each returns its chats.
        for ws in self
            .sidebar_state
            .workspace_store
            .snoozed_workspaces(now_ms)
        {
            cmds.push(PaletteCommandSpec {
                id: format!("pal-cmd-wake:{}", ws.id),
                label: format!("Wake {}", ws.name),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec![
                    "unsnooze".into(),
                    "wake workspace".into(),
                    "unhibernate workspace".into(),
                    "return workspace".into(),
                    ws.name.clone(),
                ],
                tab_context: false,
                global: true,
            });
        }

        // Dynamic "Move to <ws>" actions in tab-context mode
        for ws in self
            .sidebar_state
            .workspace_store
            .visible_workspaces(now_ms)
        {
            cmds.push(PaletteCommandSpec {
                id: format!("pal-cmd-move-ws:{}", ws.id),
                label: format!("Move to workspace: {}", ws.name),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: vec![ws.name.clone()],
                tab_context: true,
                global: move_session_target.is_some(),
            });
        }

        if let Some(workspace) = self.browser_profile_workspace() {
            cmds.push(PaletteCommandSpec {
                id: "pal-cmd-ws-browser-profile".into(),
                label: if workspace.own_browser_profile {
                    "Workspace: Use shared browser profile"
                } else {
                    "Workspace: Use own browser profile"
                }
                .into(),
                chord: String::new(),
                category: PaletteCategory::WorkspacesAndWindows,
                destructive: false,
                aliases: [
                    "browser profile",
                    "own profile",
                    "bookmarks",
                    "chrome profile",
                    "inne profile",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                tab_context: false,
                global: true,
            });
        }

        cmds.extend(self.room_palette_commands());

        // Pluggable updater commands contributed by `update_ui.rs` (M2)
        for entry in self.update_palette_commands() {
            cmds.push(PaletteCommandSpec {
                id: entry.id,
                label: entry.label,
                chord: entry.chord,
                category: PaletteCategory::from_label(entry.category),
                destructive: false,
                aliases: vec![entry.category.to_string()],
                tab_context: false,
                global: true,
            });
        }

        cmds
    }
}
