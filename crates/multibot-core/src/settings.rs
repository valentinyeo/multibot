use crate::smart_sections::AllSidebarSmartSectionsConfig;
use anyhow::Result;
use multibot_gpu::GpuPreference;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_CHAT_FONT_SIZE_PT: u16 = 14;
pub const MIN_CHAT_FONT_SIZE_PT: u16 = 10;
pub const MAX_CHAT_FONT_SIZE_PT: u16 = 28;
pub const DEFAULT_UI_SCALE_PCT: u16 = 100;
pub const MAX_SLASH_COMMAND_USAGE: usize = 200;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarMode {
    #[default]
    Open,
    Collapsed,
    Hidden,
}

impl SidebarMode {
    /// Canonical 3-state cycle (`Ctrl+Shift+B`): Open -> Collapsed -> Hidden -> Open.
    pub fn cycle(self) -> Self {
        match self {
            Self::Open => Self::Collapsed,
            Self::Collapsed => Self::Hidden,
            Self::Hidden => Self::Open,
        }
    }
}

/// Look chosen from `Ctrl+K`: obsidian `Night` (default), Alabaster Paper `Day`, or `System`,
/// which follows the OS light/dark appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    Night,
    Day,
    System,
}

pub const MAX_IDENTITY_FILE_LEN: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostConfig {
    pub name: String,
    pub hostname: String,
    pub user: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

fn default_chat_font_size_pt() -> u16 {
    DEFAULT_CHAT_FONT_SIZE_PT
}

fn default_ui_scale_pct() -> u16 {
    DEFAULT_UI_SCALE_PCT
}

fn default_true() -> bool {
    true
}

/// Validates an SSH `IdentityFile` path string and returns the trimmed slice.
/// Rejects ASCII/Unicode control chars (checked BEFORE trimming), empty/whitespace-only strings,
/// paths exceeding `MAX_IDENTITY_FILE_LEN`, and leading `-` (prevents OpenSSH option injection).
/// Spaces inside paths (e.g. `C:/Users/Example User/.../id_ed25519`) are permitted because
/// callers pass the value as a single `Command` argv element, never via shell interpolation.
pub fn validate_identity_file_str(raw: &str) -> Result<&str> {
    if raw.chars().any(char::is_control) {
        anyhow::bail!("SSH identity_file contains control characters: {raw:?}");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("SSH identity_file cannot be empty");
    }
    if trimmed.len() > MAX_IDENTITY_FILE_LEN {
        anyhow::bail!("SSH identity_file exceeds {MAX_IDENTITY_FILE_LEN} bytes");
    }
    if trimmed.starts_with('-') {
        anyhow::bail!("SSH identity_file must not start with '-': {trimmed:?}");
    }
    Ok(trimmed)
}

/// Convenience wrapper returning `Some(trimmed)` if `raw` is a safe SSH `IdentityFile` path.
pub fn sanitize_identity_file(raw: &str) -> Option<String> {
    validate_identity_file_str(raw).ok().map(str::to_string)
}

impl SshHostConfig {
    pub fn ssh_target(&self) -> String {
        if self.user.trim().is_empty() {
            self.hostname.trim().to_string()
        } else {
            format!("{}@{}", self.user.trim(), self.hostname.trim())
        }
    }

    /// Returns `Ok(Some(trimmed))` when `identity_file` is present and valid,
    /// `Ok(None)` when `identity_file` is `None`, and `Err` if `Some` fails validation.
    pub fn validated_identity_file(&self) -> Result<Option<&str>> {
        match self.identity_file.as_deref() {
            None => Ok(None),
            Some(raw) => validate_identity_file_str(raw).map(Some),
        }
    }

    /// Appends `-o IdentitiesOnly=yes -i <identity_file>` when a key is configured, and nothing
    /// otherwise. Without `IdentitiesOnly`, OpenSSH offers every SSH agent key before this one,
    /// so a locked agent such as 1Password asks to be unlocked for a key the host never needed.
    /// Callers must append these before `--`.
    pub fn push_ssh_identity_args(&self, args: &mut Vec<String>) -> Result<()> {
        if let Some(identity) = self.validated_identity_file()? {
            args.extend(["-o", "IdentitiesOnly=yes", "-i", identity].map(str::to_string));
        }
        Ok(())
    }
}

/// How often, and when last, a slash command or skill was used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommandUsage {
    pub count: u32,
    pub last_used_ms: i64,
}

/// Ranks commands by use count, with a bounded boost for recent use.
///
/// The boost at most doubles a count, so one fresh use never beats a real habit.
pub fn slash_command_frecency_score(usage: &SlashCommandUsage, now_ms: i64) -> u64 {
    let age_ms = now_ms.saturating_sub(usage.last_used_ms);
    let recency = if age_ms <= DAY_MS {
        200
    } else if age_ms <= 7 * DAY_MS {
        150
    } else if age_ms <= 30 * DAY_MS {
        115
    } else {
        100
    };
    u64::from(usage.count) * recency
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultibotSettings {
    #[serde(default)]
    pub browser_split_ratio: Option<f32>,
    /// Computer View's share of the chat column, so a resized pane survives a restart.
    #[serde(default)]
    pub computer_split_ratio: Option<f32>,
    #[serde(default)]
    pub voice: crate::voice::VoiceSettings,
    #[serde(default)]
    pub gpu: GpuPreference,
    #[serde(default)]
    pub ssh_hosts: Vec<SshHostConfig>,
    /// Connect the bundled local `multibotd` as the `localhost` host alongside SSH hosts.
    #[serde(default = "default_true")]
    pub enable_local_host: bool,
    /// Folder on this PC that holds the user's projects. `None` keeps the built-in locations.
    #[serde(default)]
    pub local_projects_dir: Option<String>,
    #[serde(default)]
    pub selected_host: Option<String>,
    #[serde(default)]
    pub sidebar_mode: SidebarMode,
    #[serde(default)]
    pub shell_fullscreen: bool,
    #[serde(default = "default_chat_font_size_pt")]
    pub chat_font_size_pt: u16,
    #[serde(default = "default_true")]
    pub queue_while_working: bool,
    #[serde(default = "default_ui_scale_pct")]
    pub ui_scale_pct: u16,
    #[serde(default)]
    pub dismissed_update_version: Option<String>,
    #[serde(default)]
    pub last_update_etag: Option<String>,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub theme: ThemePreference,
    /// Closing the last window hides Multibot to the Windows tray instead of quitting.
    #[serde(default)]
    pub keep_running_in_tray: bool,
    /// Agents on connected hosts may read the remaining subscription quotas.
    #[serde(default)]
    pub allow_agent_usage_limits: bool,
    /// Old short replies to automated pings shrink to one line once a newer reply arrives.
    #[serde(default = "default_true")]
    pub fold_old_background_updates: bool,
    /// Off shows every workspace as one flat list. Stored groups stay on disk.
    #[serde(default = "default_true")]
    pub show_sidebar_groups: bool,
    /// Splits the `All` sidebar into Unread, Active, Proactive and Idle sections.
    #[serde(default)]
    pub all_sidebar_smart_sections: bool,
    #[serde(default = "default_true")]
    pub all_sidebar_section_unread: bool,
    #[serde(default = "default_true")]
    pub all_sidebar_section_proactive: bool,
    #[serde(default = "default_true")]
    pub all_sidebar_section_idle: bool,
    /// Slash command and skill use counts, keyed by lowercase name without `/` or `$`.
    #[serde(default)]
    pub slash_command_usage: BTreeMap<String, SlashCommandUsage>,
}

impl Default for MultibotSettings {
    fn default() -> Self {
        Self {
            browser_split_ratio: None,
            computer_split_ratio: None,
            voice: crate::voice::VoiceSettings::default(),
            gpu: GpuPreference::default(),
            ssh_hosts: Vec::new(),
            enable_local_host: true,
            local_projects_dir: None,
            selected_host: None,
            sidebar_mode: SidebarMode::Open,
            shell_fullscreen: false,
            chat_font_size_pt: DEFAULT_CHAT_FONT_SIZE_PT,
            queue_while_working: true,
            ui_scale_pct: DEFAULT_UI_SCALE_PCT,
            dismissed_update_version: None,
            last_update_etag: None,
            auto_check_updates: true,
            theme: ThemePreference::Night,
            keep_running_in_tray: false,
            allow_agent_usage_limits: false,
            fold_old_background_updates: true,
            show_sidebar_groups: true,
            all_sidebar_smart_sections: false,
            all_sidebar_section_unread: true,
            all_sidebar_section_proactive: true,
            all_sidebar_section_idle: true,
            slash_command_usage: BTreeMap::new(),
        }
    }
}

/// Cleans up a typed projects folder. Blank means the default; a partial path is an error because
/// the daemon would ignore it.
pub fn normalize_local_projects_dir(raw: &str) -> Result<Option<String>> {
    // Windows "Copy as path" wraps the path in quotes.
    let dir = raw.trim().trim_matches('"').trim();
    if dir.is_empty() {
        return Ok(None);
    }
    let under_home = dir == "~" || dir.starts_with("~/") || dir.starts_with("~\\");
    if dir.chars().any(char::is_control) || !(under_home || Path::new(dir).is_absolute()) {
        anyhow::bail!("Use a full folder path, for example ~/Documents/GitHub.");
    }
    Ok(Some(dir.to_string()))
}

fn shorten_home(dir: &str, home: Option<&Path>) -> String {
    let Some(rest) = home.and_then(|home| Path::new(dir).strip_prefix(home).ok()) else {
        return dir.to_string();
    };
    std::iter::once("~".into())
        .chain(rest.iter().map(|part| part.to_string_lossy()))
        .collect::<Vec<_>>()
        .join("/")
}

impl MultibotSettings {
    pub fn all_sidebar_smart_sections_config(&self) -> AllSidebarSmartSectionsConfig {
        AllSidebarSmartSectionsConfig {
            enabled: self.all_sidebar_smart_sections,
            unread: self.all_sidebar_section_unread,
            proactive: self.all_sidebar_section_proactive,
            idle: self.all_sidebar_section_idle,
        }
    }

    /// Where a new project called `name` lands on this PC, shortened with `~` for display.
    pub fn local_project_label(&self, name: &str) -> String {
        let root = match self.local_projects_dir.as_deref() {
            Some(dir) => shorten_home(dir, dirs::home_dir().as_deref()),
            None => "~/projects".to_string(),
        };
        let separator = if root.contains('\\') { '\\' } else { '/' };
        format!("{}{separator}{name}", root.trim_end_matches(['/', '\\']))
    }

    /// Root for new app data, isolated from the legacy app and its imports.
    pub fn config_dir() -> PathBuf {
        #[cfg(windows)]
        {
            Self::data_dir()
        }
        #[cfg(not(windows))]
        {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("multibot")
        }
    }

    /// Returns `%APPDATA%\Multibot` on Windows or `~/.config/Multibot` on Linux/macOS.
    /// Completely isolated from legacy `%APPDATA%\ZigShell`.
    pub fn favicons_dir() -> PathBuf {
        Self::data_dir().join("favicons")
    }

    pub fn data_dir() -> PathBuf {
        // Windows known-folder APIs can ignore process-local profile overrides.
        #[cfg(target_os = "windows")]
        if let Some(path) = std::env::var_os("MULTIBOT_DATA_DIR").map(PathBuf::from)
            && path.is_absolute()
        {
            return path;
        }
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Multibot")
    }

    pub fn settings_path() -> PathBuf {
        Self::data_dir().join("settings.json")
    }

    pub fn gpu_report_path() -> PathBuf {
        Self::data_dir().join("last-gpu.txt")
    }

    pub fn workspaces_path() -> PathBuf {
        Self::data_dir().join("workspaces.json")
    }

    pub fn palette_stats_path() -> PathBuf {
        Self::data_dir().join("palette-stats.json")
    }

    pub fn outbox_path() -> PathBuf {
        Self::data_dir().join("chat-outbox.json")
    }

    pub fn startup_snapshot_path() -> PathBuf {
        Self::config_dir().join("startup-snapshot.json")
    }

    pub fn chat_cache_dir() -> PathBuf {
        Self::data_dir().join("chatcache")
    }

    pub fn image_cache_dir() -> PathBuf {
        Self::data_dir().join("imgcache")
    }

    pub fn file_cache_dir() -> PathBuf {
        Self::config_dir().join("cache").join("files")
    }

    pub fn updates_dir() -> PathBuf {
        Self::data_dir().join("updates")
    }

    /// Default folder for the chat gallery's Save As dialog.
    pub fn default_download_dir() -> PathBuf {
        dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn load() -> Self {
        Self::load_from(&Self::settings_path()).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::settings_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        // Use counts save on ordinary sends, so an interrupted write must keep the old file.
        crate::workspaces::atomic_write_json(path, self)
    }

    /// Counts one use of a slash command or skill, keeping the map at
    /// [`MAX_SLASH_COMMAND_USAGE`] entries by dropping the lowest frecency.
    pub fn record_slash_command_use(&mut self, name: &str, now_ms: i64) {
        let key = name
            .trim()
            .trim_start_matches(['/', '$'])
            .to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        let usage = self
            .slash_command_usage
            .entry(key.clone())
            .or_insert(SlashCommandUsage {
                count: 0,
                last_used_ms: now_ms,
            });
        usage.count = usage.count.saturating_add(1);
        usage.last_used_ms = now_ms;

        if self.slash_command_usage.len() <= MAX_SLASH_COMMAND_USAGE {
            return;
        }
        // The command just used always stays, or a full map could never learn a new one.
        let mut ranked: Vec<_> = self
            .slash_command_usage
            .iter()
            .map(|(name, usage)| {
                (
                    *name == key,
                    slash_command_frecency_score(usage, now_ms),
                    usage.last_used_ms,
                    name.clone(),
                )
            })
            .collect();
        ranked.sort_unstable_by(|a, b| b.cmp(a));
        for (_, _, _, name) in ranked.drain(MAX_SLASH_COMMAND_USAGE..) {
            self.slash_command_usage.remove(&name);
        }
    }

    pub fn merge_hosts(&mut self, incoming: Vec<SshHostConfig>) -> usize {
        let mut added = 0;
        for host in incoming {
            if let Some(existing) = self.ssh_hosts.iter_mut().find(|existing| {
                existing.hostname.eq_ignore_ascii_case(&host.hostname)
                    && existing.user.eq_ignore_ascii_case(&host.user)
                    && existing.port == host.port
            }) {
                if existing.identity_file.is_none() && host.identity_file.is_some() {
                    existing.identity_file = host.identity_file;
                }
            } else {
                self.ssh_hosts.push(host);
                added += 1;
            }
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_data_dir_honors_override() {
        let path = std::env::temp_dir().join("multibot-isolated-profile-test");
        if std::env::var_os("MULTIBOT_DATA_DIR_TEST_CHILD").is_some() {
            assert_eq!(MultibotSettings::data_dir(), path);
            return;
        }
        // A subprocess avoids changing the environment of parallel tests.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "settings::tests::windows_data_dir_honors_override",
            ])
            .env("MULTIBOT_DATA_DIR", path)
            .env("MULTIBOT_DATA_DIR_TEST_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn local_host_is_enabled_by_default_and_roundtrips_disabled() {
        assert!(MultibotSettings::default().enable_local_host);
        let legacy: MultibotSettings = serde_json::from_str("{}").unwrap();
        assert!(legacy.enable_local_host);
        let legacy_hosts: MultibotSettings =
            serde_json::from_str(r#"{"ssh_hosts":[]}"#).unwrap();
        assert!(legacy_hosts.enable_local_host);

        let dir = std::env::temp_dir().join(format!(
            "multibot-local-host-{}",
            std::process::id()
        ));
        let path = dir.join("settings.json");
        let settings = MultibotSettings {
            enable_local_host: false,
            ..Default::default()
        };
        settings.save_to(&path).unwrap();
        assert!(!MultibotSettings::load_from(&path).unwrap().enable_local_host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_projects_dir_defaults_to_none_and_roundtrips() {
        let legacy: MultibotSettings =
            serde_json::from_str(r#"{"enable_local_host":true}"#).unwrap();
        assert_eq!(legacy.local_projects_dir, None);

        let settings = MultibotSettings {
            local_projects_dir: Some(r"C:\Users\v\Documents\GitHub".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<MultibotSettings>(&json).unwrap(),
            settings
        );
    }

    #[test]
    fn typed_projects_folder_is_cleaned_up_or_refused() {
        for blank in ["", "   ", "\"\""] {
            assert_eq!(normalize_local_projects_dir(blank).unwrap(), None);
        }
        let absolute = std::env::temp_dir().to_string_lossy().into_owned();
        for (raw, dir) in [
            ("  ~/Documents/GitHub ".to_string(), "~/Documents/GitHub"),
            (format!("\"{absolute}\""), absolute.as_str()),
        ] {
            assert_eq!(
                normalize_local_projects_dir(&raw).unwrap().as_deref(),
                Some(dir)
            );
        }
        for bad in ["projects", "../projects", "~other/projects"] {
            assert!(normalize_local_projects_dir(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn local_project_label_shows_the_chosen_folder() {
        let label = |dir: Option<&str>| {
            MultibotSettings {
                local_projects_dir: dir.map(str::to_string),
                ..Default::default()
            }
            .local_project_label("app")
        };
        assert_eq!(label(None), "~/projects/app");
        assert_eq!(label(Some("~/Documents/GitHub/")), "~/Documents/GitHub/app");
        assert_eq!(label(Some(r"D:\repos")), r"D:\repos\app");

        let home = std::env::temp_dir().join("someone");
        let nested = home.join("Documents").join("GitHub");
        assert_eq!(
            shorten_home(&nested.to_string_lossy(), Some(&home)),
            "~/Documents/GitHub"
        );
        assert_eq!(shorten_home("/srv/code", Some(&home)), "/srv/code");
        assert_eq!(shorten_home("/srv/code", None), "/srv/code");
    }

    #[test]
    fn settings_roundtrip_and_default_is_auto_integrated() {
        let dir =
            std::env::temp_dir().join(format!("multibot-settings-test-{}", std::process::id()));
        let path = dir.join("settings.json");

        let mut settings = MultibotSettings::default();
        assert_eq!(settings.gpu, GpuPreference::AutoIntegrated);
        settings.ssh_hosts.push(SshHostConfig {
            name: "contabo".into(),
            hostname: "example.com".into(),
            user: "ubuntu".into(),
            port: 22,
            identity_file: None,
        });
        settings.sidebar_mode = SidebarMode::Collapsed;
        settings.chat_font_size_pt = 16;
        settings.dismissed_update_version = Some("0.1.9".into());
        settings.save_to(&path).unwrap();

        let loaded = MultibotSettings::load_from(&path).unwrap();
        assert_eq!(loaded, settings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shell_fullscreen_defaults_off_and_roundtrips_both_choices() {
        let dir =
            std::env::temp_dir().join(format!("multibot-shell-layout-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut settings: MultibotSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.shell_fullscreen);
        for fullscreen in [true, false] {
            settings.shell_fullscreen = fullscreen;
            settings.save_to(&path).unwrap();
            assert_eq!(
                MultibotSettings::load_from(&path).unwrap().shell_fullscreen,
                fullscreen
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_defaults_match_empty_json() {
        let from_empty: MultibotSettings = serde_json::from_str("{}").unwrap();
        let def = MultibotSettings::default();
        assert_eq!(from_empty, def);
        assert_eq!(def.sidebar_mode, SidebarMode::Open);
        assert_eq!(def.chat_font_size_pt, DEFAULT_CHAT_FONT_SIZE_PT);
        assert_eq!(def.ui_scale_pct, DEFAULT_UI_SCALE_PCT);
        assert_eq!(def.dismissed_update_version, None);
        assert_eq!(def.last_update_etag, None);
        assert!(def.auto_check_updates);
        assert_eq!(def.theme, ThemePreference::Night);
    }

    #[test]
    fn theme_preference_defaults_to_night_and_roundtrips_every_choice() {
        let legacy: MultibotSettings = serde_json::from_str(r#"{"sidebar_mode":"open"}"#).unwrap();
        assert_eq!(legacy.theme, ThemePreference::Night);
        let dir = std::env::temp_dir().join(format!("multibot-theme-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut settings = MultibotSettings::default();
        for (pref, json) in [
            (ThemePreference::Day, "\"day\""),
            (ThemePreference::System, "\"system\""),
            (ThemePreference::Night, "\"night\""),
        ] {
            settings.theme = pref;
            settings.save_to(&path).unwrap();
            assert!(std::fs::read_to_string(&path).unwrap().contains(json));
            assert_eq!(MultibotSettings::load_from(&path).unwrap().theme, pref);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keep_running_in_tray_defaults_off_and_roundtrips_both_choices() {
        let legacy: MultibotSettings = serde_json::from_str(r#"{"sidebar_mode":"open"}"#).unwrap();
        assert!(!legacy.keep_running_in_tray);
        let dir = std::env::temp_dir().join(format!("multibot-tray-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut settings = MultibotSettings::default();
        for keep in [true, false] {
            settings.keep_running_in_tray = keep;
            settings.save_to(&path).unwrap();
            assert_eq!(
                MultibotSettings::load_from(&path)
                    .unwrap()
                    .keep_running_in_tray,
                keep
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn agent_usage_limits_default_off_and_roundtrip() {
        let legacy: MultibotSettings = serde_json::from_str(r#"{"sidebar_mode":"open"}"#).unwrap();
        assert!(!legacy.allow_agent_usage_limits);
        assert!(!MultibotSettings::default().allow_agent_usage_limits);
        let settings = MultibotSettings {
            allow_agent_usage_limits: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let loaded: MultibotSettings = serde_json::from_str(&json).unwrap();
        assert!(loaded.allow_agent_usage_limits);
    }

    #[test]
    fn fold_old_background_updates_defaults_on_and_roundtrips_both_choices() {
        let legacy: MultibotSettings = serde_json::from_str(r#"{"sidebar_mode":"open"}"#).unwrap();
        assert!(legacy.fold_old_background_updates);
        assert!(MultibotSettings::default().fold_old_background_updates);
        let dir = std::env::temp_dir().join(format!("multibot-fold-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut settings = MultibotSettings::default();
        for fold in [false, true] {
            settings.fold_old_background_updates = fold;
            settings.save_to(&path).unwrap();
            assert_eq!(
                MultibotSettings::load_from(&path)
                    .unwrap()
                    .fold_old_background_updates,
                fold
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn show_sidebar_groups_defaults_on_and_roundtrips_both_choices() {
        let legacy: MultibotSettings = serde_json::from_str(r#"{"sidebar_mode":"open"}"#).unwrap();
        assert!(legacy.show_sidebar_groups);
        assert!(MultibotSettings::default().show_sidebar_groups);
        for show in [false, true] {
            let settings = MultibotSettings {
                show_sidebar_groups: show,
                ..Default::default()
            };
            let json = serde_json::to_string(&settings).unwrap();
            let loaded: MultibotSettings = serde_json::from_str(&json).unwrap();
            assert_eq!(loaded.show_sidebar_groups, show);
        }
    }

    #[test]
    fn smart_sections_default_off_with_every_section_ready_and_roundtrip() {
        let legacy: MultibotSettings = serde_json::from_str(r#"{"sidebar_mode":"open"}"#).unwrap();
        for settings in [legacy, MultibotSettings::default()] {
            assert_eq!(
                settings.all_sidebar_smart_sections_config(),
                AllSidebarSmartSectionsConfig {
                    enabled: false,
                    unread: true,
                    proactive: true,
                    idle: true,
                }
            );
        }
        // One field differs from the rest each time, so a swapped mapping cannot pass.
        for on in 0..4 {
            let settings = MultibotSettings {
                all_sidebar_smart_sections: on == 0,
                all_sidebar_section_unread: on == 1,
                all_sidebar_section_proactive: on == 2,
                all_sidebar_section_idle: on == 3,
                ..Default::default()
            };
            let json = serde_json::to_string(&settings).unwrap();
            let loaded: MultibotSettings = serde_json::from_str(&json).unwrap();
            assert_eq!(loaded, settings);
            assert_eq!(
                loaded.all_sidebar_smart_sections_config(),
                AllSidebarSmartSectionsConfig {
                    enabled: on == 0,
                    unread: on == 1,
                    proactive: on == 2,
                    idle: on == 3,
                }
            );
        }
    }

    #[test]
    fn slash_command_usage_defaults_empty_and_survives_a_reload() {
        let legacy: MultibotSettings = serde_json::from_str(r#"{"sidebar_mode":"open"}"#).unwrap();
        assert!(legacy.slash_command_usage.is_empty());

        let dir = std::env::temp_dir().join(format!("multibot-slash-usage-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut settings = MultibotSettings::default();
        for name in ["/Poteto-Mode", " $poteto-mode ", "poteto-mode"] {
            settings.record_slash_command_use(name, 42);
        }
        settings.record_slash_command_use(" / ", 42);
        settings.save_to(&path).unwrap();
        let loaded = MultibotSettings::load_from(&path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            loaded.slash_command_usage,
            BTreeMap::from([(
                "poteto-mode".to_string(),
                SlashCommandUsage {
                    count: 3,
                    last_used_ms: 42
                }
            )])
        );
    }

    #[test]
    fn slash_command_usage_prunes_to_the_strongest_entries() {
        let mut settings = MultibotSettings::default();
        for name in 0..MAX_SLASH_COMMAND_USAGE {
            settings.record_slash_command_use(&format!("habit-{name}"), 0);
            settings.record_slash_command_use(&format!("habit-{name}"), 0);
        }
        settings
            .slash_command_usage
            .get_mut("habit-7")
            .unwrap()
            .count = 1;
        settings.record_slash_command_use("newcomer", 0);
        assert_eq!(settings.slash_command_usage.len(), MAX_SLASH_COMMAND_USAGE);
        assert!(!settings.slash_command_usage.contains_key("habit-7"));

        // Every other entry now outranks a single use, yet a new command still gets in.
        settings.record_slash_command_use("newcomer", 0);
        settings.record_slash_command_use("latest", 0);
        assert_eq!(settings.slash_command_usage.len(), MAX_SLASH_COMMAND_USAGE);
        assert!(settings.slash_command_usage.contains_key("latest"));
    }

    #[test]
    fn slash_command_frecency_puts_habit_before_a_single_recent_use() {
        let now = 1_000 * DAY_MS;
        let score = |count, age_days: i64| {
            slash_command_frecency_score(
                &SlashCommandUsage {
                    count,
                    last_used_ms: now - age_days * DAY_MS,
                },
                now,
            )
        };
        assert!(score(10, 6) > score(1, 0));
        assert!(score(10, 365) > score(1, 0));
        for (recent, older) in [(0, 6), (6, 29), (29, 365)] {
            assert!(score(3, recent) > score(3, older));
        }
        assert_eq!(score(0, 0), 0);
    }

    #[test]
    fn slice1_settings_json_backward_compat() {
        let legacy = r#"{"gpu":{"mode":"auto_integrated"},"ssh_hosts":[{"name":"vps","hostname":"10.0.0.1","user":"ubuntu","port":22}],"selected_host":"vps"}"#;
        let parsed: MultibotSettings = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.gpu, GpuPreference::AutoIntegrated);
        assert_eq!(parsed.ssh_hosts.len(), 1);
        assert_eq!(parsed.ssh_hosts[0].identity_file, None);
        assert_eq!(parsed.selected_host.as_deref(), Some("vps"));
        assert_eq!(parsed.sidebar_mode, SidebarMode::Open);
        assert_eq!(parsed.chat_font_size_pt, 14);
        assert_eq!(parsed.ui_scale_pct, 100);
        assert_eq!(parsed.dismissed_update_version, None);
        assert_eq!(parsed.last_update_etag, None);
        assert!(parsed.auto_check_updates);
    }

    #[test]
    fn sidebar_mode_cycle() {
        assert_eq!(SidebarMode::Open.cycle(), SidebarMode::Collapsed);
        assert_eq!(SidebarMode::Collapsed.cycle(), SidebarMode::Hidden);
        assert_eq!(SidebarMode::Hidden.cycle(), SidebarMode::Open);
    }

    #[test]
    fn ssh_target_trims_hostname_and_user() {
        let with_user = SshHostConfig {
            name: "vps".into(),
            hostname: "  example.com  ".into(),
            user: "  ubuntu  ".into(),
            port: 22,
            identity_file: None,
        };
        assert_eq!(with_user.ssh_target(), "ubuntu@example.com");

        let blank_user = SshHostConfig {
            name: "vps".into(),
            hostname: "  example.com  ".into(),
            user: "   ".into(),
            port: 22,
            identity_file: None,
        };
        assert_eq!(blank_user.ssh_target(), "example.com");
    }

    #[test]
    fn ssh_host_identity_file_serde_compat_and_skip_none() {
        let legacy_json = r#"{"name":"vps","hostname":"10.0.0.1","user":"ubuntu","port":22}"#;
        let parsed: SshHostConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.identity_file, None);

        let serialized_none = serde_json::to_string(&parsed).unwrap();
        assert!(
            !serialized_none.contains("identity_file"),
            "identity_file=None should be omitted from JSON: {serialized_none}"
        );

        let with_key = SshHostConfig {
            identity_file: Some(
                r"C:\Users\Valentin Yeo\AppData\Roaming\ZigShell\ssh-key\id_ed25519".into(),
            ),
            ..parsed
        };
        let serialized_some = serde_json::to_string(&with_key).unwrap();
        let roundtripped: SshHostConfig = serde_json::from_str(&serialized_some).unwrap();
        assert_eq!(roundtripped, with_key);
    }

    #[test]
    fn validate_identity_file_accepts_valid_and_rejects_injection() {
        for ok in [
            r"C:\Users\Valentin Yeo\AppData\Roaming\ZigShell\ssh-key\id_ed25519",
            "C:/Users/Example User/ZigShell/ssh-key/multibot_ed25519",
            "~/.ssh/id_ed25519",
            "/home/u/.ssh/id_ed25519",
            r"\\server\share\id_ed25519",
            "  /home/u/.ssh/id_ed25519  ",
        ] {
            assert!(
                validate_identity_file_str(ok).is_ok(),
                "expected valid identity_file {ok:?}"
            );
            assert!(sanitize_identity_file(ok).is_some());
        }

        let overlong = "a".repeat(MAX_IDENTITY_FILE_LEN + 1);
        for bad in [
            "",
            "   ",
            "-oProxyCommand=evil",
            "  -F/tmp/evil",
            "/path\nProxyCommand=id",
            "/path\rbad",
            "/path\0bad",
            "/path\tbad",
            "/path\x7fbad",
            overlong.as_str(),
        ] {
            assert!(
                validate_identity_file_str(bad).is_err(),
                "expected invalid identity_file to be rejected: {bad:?}"
            );
            assert!(sanitize_identity_file(bad).is_none());
        }
    }

    #[test]
    fn ssh_identity_args_limit_ssh_to_the_configured_key() {
        let args_for = |identity_file: Option<&str>| {
            let host = SshHostConfig {
                name: "vps".into(),
                hostname: "example.com".into(),
                user: "ubuntu".into(),
                port: 22,
                identity_file: identity_file.map(str::to_string),
            };
            let mut args = vec!["-T".to_string()];
            let result = host.push_ssh_identity_args(&mut args);
            (result.is_ok(), args)
        };
        assert_eq!(
            args_for(Some("  C:/Users/Example User/key  ")),
            (
                true,
                [
                    "-T",
                    "-o",
                    "IdentitiesOnly=yes",
                    "-i",
                    "C:/Users/Example User/key"
                ]
                .map(str::to_string)
                .to_vec()
            )
        );
        assert_eq!(args_for(None), (true, vec!["-T".to_string()]));
        assert_eq!(
            args_for(Some("-oProxyCommand=evil")),
            (false, vec!["-T".to_string()])
        );
    }

    #[test]
    fn merge_hosts_backfills_missing_identity_file_without_duplicating() {
        let mut settings = MultibotSettings::default();
        let added = settings.merge_hosts(vec![SshHostConfig {
            name: "vps".into(),
            hostname: "example.com".into(),
            user: "ubuntu".into(),
            port: 22,
            identity_file: None,
        }]);
        assert_eq!(added, 1);

        // Backfills missing identity_file without duplicating the host.
        let added2 = settings.merge_hosts(vec![SshHostConfig {
            name: "vps-config".into(),
            hostname: "EXAMPLE.COM".into(),
            user: "UBUNTU".into(),
            port: 22,
            identity_file: Some("~/.ssh/zig_ed25519".into()),
        }]);
        assert_eq!(added2, 0);
        assert_eq!(settings.ssh_hosts.len(), 1);
        assert_eq!(
            settings.ssh_hosts[0].identity_file.as_deref(),
            Some("~/.ssh/zig_ed25519")
        );

        // Does NOT overwrite an already-configured identity_file.
        let added3 = settings.merge_hosts(vec![SshHostConfig {
            name: "vps-other".into(),
            hostname: "example.com".into(),
            user: "ubuntu".into(),
            port: 22,
            identity_file: Some("~/.ssh/other".into()),
        }]);
        assert_eq!(added3, 0);
        assert_eq!(
            settings.ssh_hosts[0].identity_file.as_deref(),
            Some("~/.ssh/zig_ed25519")
        );
    }
}
