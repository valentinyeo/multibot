use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::state::{PaletteEntry, SharedAppStore};
use crate::theme::{self, RADIUS_CHIP, RADIUS_ROW};
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Styled, TestSupportExt,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    div, px, relative,
};
use multibot_core::{MultibotSettings, SidebarMode};
use multibot_updater::{
    ReleaseInfo, StagedUpdate, UpdateState,
    contains_forbidden_duration_wording as updater_contains_forbidden_duration_wording,
    has_forbidden_control_or_bidi, is_newer_version,
};
use std::path::PathBuf;

pub(crate) const MAX_COLLAPSED_NOTES: usize = 3;

pub(crate) const PALETTE_CMD_UPDATE_CHECK: &str = "pal-cmd-update-check";
pub(crate) const PALETTE_CMD_UPDATE_ACTION: &str = "pal-cmd-update-action";
pub(crate) const PALETTE_CMD_UPDATE_RESTART: &str = "pal-cmd-update-restart";
pub(crate) const PALETTE_CMD_UPDATE_CHANGELOG: &str = "pal-cmd-update-changelog";

/// Deterministic UI intents emitted by the update card and `Ctrl+K` commands for the app runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpdateUiAction {
    CheckForUpdates,
    DownloadAndRestart(ReleaseInfo),
    ApplyAndRestart(StagedUpdate),
    RestartApp,
    RetryUpdate,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct UpdateUiState {
    pub state: UpdateState,
    pub notes_expanded: bool,
    pub error_dismissed: bool,
    pub last_release: Option<ReleaseInfo>,
    pub pending_action: Option<UpdateUiAction>,
    pub settings_path_override: Option<PathBuf>,
}

impl UpdateUiState {
    pub(crate) fn normalize_version(raw: &str) -> String {
        let trimmed = raw.trim();
        trimmed.strip_prefix('v').unwrap_or(trimmed).to_string()
    }

    /// Updates `self.state` and returns `true` ONLY when state actually changed
    /// (Hard Invariant #4: zero UI redraws on `304 Not Modified` / unchanged checks).
    pub(crate) fn set_update_state(&mut self, next: UpdateState) -> bool {
        if self.state == next {
            return false;
        }
        if let UpdateState::Available(ref info) = next {
            let changed_version = self
                .last_release
                .as_ref()
                .map(|prev| {
                    Self::normalize_version(&prev.version) != Self::normalize_version(&info.version)
                })
                .unwrap_or(true);
            if changed_version {
                self.notes_expanded = false;
            }
            self.last_release = Some(info.clone());
        }
        self.error_dismissed = false;
        self.state = next;
        true
    }

    /// Returns `true` when `candidate_version` should stay hidden due to `dismissed_version`.
    /// Re-shows automatically whenever a strictly newer SemVer release arrives.
    pub(crate) fn is_version_dismissed(
        candidate_version: &str,
        dismissed_version: Option<&str>,
    ) -> bool {
        let Some(dismissed) = dismissed_version.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        match is_newer_version(dismissed, candidate_version) {
            Ok(true) => false,
            Ok(false) => true,
            Err(_) => {
                Self::normalize_version(candidate_version) == Self::normalize_version(dismissed)
            }
        }
    }

    pub(crate) fn is_card_visible(
        &self,
        sidebar_mode: SidebarMode,
        sidebar_shown: bool,
        dismissed_version: Option<&str>,
    ) -> bool {
        if !sidebar_shown || sidebar_mode != SidebarMode::Open {
            return false;
        }
        match &self.state {
            UpdateState::Available(info) => {
                !Self::is_version_dismissed(&info.version, dismissed_version)
            }
            UpdateState::ReadyToRestart(staged) => {
                !Self::is_version_dismissed(&staged.version, dismissed_version)
            }
            UpdateState::Downloading { .. }
            | UpdateState::Verifying { .. }
            | UpdateState::Applying { .. } => true,
            UpdateState::Error { .. } => !self.error_dismissed,
            UpdateState::Idle | UpdateState::Checking | UpdateState::UpToDate => false,
        }
    }

    /// Dismisses the currently displayed update prompt, persisting the normalized version into
    /// `settings.dismissed_update_version` for versioned prompts.
    pub(crate) fn dismiss_current_version(
        &mut self,
        settings: &mut MultibotSettings,
    ) -> Option<String> {
        match &self.state {
            UpdateState::Available(info) => {
                let ver = Self::normalize_version(&info.version);
                settings.dismissed_update_version = Some(ver.clone());
                self.notes_expanded = false;
                Some(ver)
            }
            UpdateState::ReadyToRestart(staged) => {
                let ver = Self::normalize_version(&staged.version);
                settings.dismissed_update_version = Some(ver.clone());
                self.notes_expanded = false;
                Some(ver)
            }
            UpdateState::Error { .. } => {
                self.error_dismissed = true;
                None
            }
            _ => None,
        }
    }

    pub(crate) fn toggle_notes_expanded(&mut self) {
        self.notes_expanded = !self.notes_expanded;
    }

    /// Defense-in-depth filter stripping blank lines, control/bidi characters, and any forbidden
    /// time/duration wording so even a directly constructed `ReleaseInfo`/`StagedUpdate` cannot
    /// render prohibited or spoofed copy.
    pub(crate) fn safe_notes<'a>(all_notes: &'a [String]) -> Vec<&'a str> {
        all_notes
            .iter()
            .map(String::as_str)
            .filter(|note| {
                if has_forbidden_control_or_bidi(note) {
                    return false;
                }
                let trimmed = note.trim();
                !trimmed.is_empty() && !contains_forbidden_duration_wording(trimmed)
            })
            .collect()
    }

    pub(crate) fn visible_notes<'a>(&self, all_notes: &'a [String]) -> Vec<&'a str> {
        let safe = Self::safe_notes(all_notes);
        if self.notes_expanded || safe.len() <= MAX_COLLAPSED_NOTES {
            safe
        } else {
            safe[..MAX_COLLAPSED_NOTES].to_vec()
        }
    }

    pub(crate) fn has_more_notes(all_notes: &[String]) -> bool {
        Self::safe_notes(all_notes).len() > MAX_COLLAPSED_NOTES
    }

    /// Overflow-safe download progress calculation returning `(0.0..=1.0, 0..=100)`.
    pub(crate) fn download_progress(
        bytes_done: u64,
        bytes_total: Option<u64>,
    ) -> Option<(f32, u8)> {
        let total = bytes_total.filter(|&t| t > 0)?;
        let clamped = bytes_done.min(total);
        let frac = (clamped as f64 / total as f64).clamp(0.0, 1.0) as f32;
        let pct = ((clamped as u128 * 100) / total as u128) as u8;
        Some((frac, pct))
    }

    fn ready_headline(version: &str) -> String {
        format!("v{} is ready", Self::normalize_version(version))
    }

    fn downloading_headline(version: &str) -> String {
        format!("Downloading v{}", Self::normalize_version(version))
    }

    fn verifying_headline(version: &str) -> String {
        format!("Verifying v{}", Self::normalize_version(version))
    }

    fn error_detail(message: &str) -> String {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            "Could not complete update.".to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// Single source of truth for all rendered card copy (verified by automated zero-duration tests).
    #[cfg(test)]
    pub(crate) fn formatted_card_strings(&self) -> Vec<String> {
        match &self.state {
            UpdateState::Available(info) => {
                let mut out = vec![Self::ready_headline(&info.version)];
                for note in self.visible_notes(&info.notes) {
                    out.push(format!("• {note}"));
                }
                if Self::has_more_notes(&info.notes) {
                    out.push(
                        if self.notes_expanded {
                            "Show less"
                        } else {
                            "Show more"
                        }
                        .to_string(),
                    );
                }
                out.push(format!(
                    "Update to v{}",
                    Self::normalize_version(&info.version)
                ));
                out.push("Later".to_string());
                out
            }
            UpdateState::ReadyToRestart(staged) => {
                let mut out = vec![Self::ready_headline(&staged.version)];
                for note in self.visible_notes(&staged.notes) {
                    out.push(format!("• {note}"));
                }
                if Self::has_more_notes(&staged.notes) {
                    out.push(
                        if self.notes_expanded {
                            "Show less"
                        } else {
                            "Show more"
                        }
                        .to_string(),
                    );
                }
                out.push(format!(
                    "Update to v{}",
                    Self::normalize_version(&staged.version)
                ));
                out.push("Later".to_string());
                out
            }
            UpdateState::Downloading {
                version,
                bytes_done,
                bytes_total,
            } => {
                let mut out = vec![Self::downloading_headline(version)];
                if let Some((_, pct)) = Self::download_progress(*bytes_done, *bytes_total) {
                    out.push(format!("{pct}%"));
                }
                out
            }
            UpdateState::Verifying { version } => vec![
                Self::verifying_headline(version),
                "Checking package integrity".to_string(),
            ],
            UpdateState::Error { message, retryable } => {
                let mut out = vec!["Update failed".to_string(), Self::error_detail(message)];
                if *retryable {
                    out.push("Retry".to_string());
                }
                out.push("Dismiss".to_string());
                out
            }
            UpdateState::Applying { .. } => vec![
                "Installing & restarting...".to_string(),
                "Multibot will reopen automatically".to_string(),
            ],
            UpdateState::Idle | UpdateState::Checking | UpdateState::UpToDate => Vec::new(),
        }
    }

    pub(crate) fn palette_entries(&self, current_version: &str) -> Vec<PaletteEntry> {
        let action_label = match &self.state {
            UpdateState::ReadyToRestart(staged) => {
                format!(
                    "Update: Relaunch to v{}",
                    Self::normalize_version(&staged.version)
                )
            }
            UpdateState::Available(_) => "Update: Download & Relaunch".to_string(),
            UpdateState::Downloading {
                version,
                bytes_done,
                bytes_total,
            } => {
                let ver = Self::normalize_version(version);
                if let Some((_, pct)) = Self::download_progress(*bytes_done, *bytes_total) {
                    format!("Update: Downloading v{ver} ({pct}%)")
                } else {
                    format!("Update: Downloading v{ver}")
                }
            }
            UpdateState::Verifying { version } => {
                format!("Update: Verifying v{}", Self::normalize_version(version))
            }
            UpdateState::Applying { version } => {
                format!("Update: Applying v{}", Self::normalize_version(version))
            }
            UpdateState::Checking => "Update: Checking...".to_string(),
            UpdateState::Error { .. } => "Update: Retry Update".to_string(),
            UpdateState::Idle | UpdateState::UpToDate => {
                format!(
                    "Update: Up to date (v{})",
                    Self::normalize_version(current_version)
                )
            }
        };

        vec![
            PaletteEntry {
                id: PALETTE_CMD_UPDATE_CHECK.to_string(),
                label: "Update: Check for Updates".to_string(),
                chord: String::new(),
                category: "Updates",
            },
            PaletteEntry {
                id: PALETTE_CMD_UPDATE_ACTION.to_string(),
                label: action_label,
                chord: String::new(),
                category: "Updates",
            },
            PaletteEntry {
                id: PALETTE_CMD_UPDATE_RESTART.to_string(),
                label: "Restart Multi Bot".to_string(),
                chord: String::new(),
                category: "Updates",
            },
            PaletteEntry {
                id: PALETTE_CMD_UPDATE_CHANGELOG.to_string(),
                label: "Changelog".to_string(),
                chord: String::new(),
                category: "Updates",
            },
        ]
    }
}

/// Delegates to [`multibot_updater::contains_forbidden_duration_wording`] (Unicode-whitespace plus
/// ZWSP `\u{200B}` and BOM `\u{FEFF}` aware, keeping ZWJ `\u{200D}` intact) to enforce Hard
/// Invariant #4 (zero time/duration wording on update UI copy).
pub(crate) fn contains_forbidden_duration_wording(text: &str) -> bool {
    updater_contains_forbidden_duration_wording(text)
}

#[path = "update_ui/view.rs"]
mod view;

#[cfg(test)]
#[path = "update_ui_tests.rs"]
mod tests;
