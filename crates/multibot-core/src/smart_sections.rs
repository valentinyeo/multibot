//! Automated sections of the `All` sidebar. They are computed from live session state and never
//! stored as a [`SessionGroup`](crate::workspaces::SessionGroup), so nothing can rename, delete
//! or move them.

use crate::workspaces::{ALL_WORKSPACES_ID, WorkspaceView};

pub const SMART_SECTION_UNREAD_ID: &str = "__smart_unread__";
pub const SMART_SECTION_ACTIVE_ID: &str = "__smart_active__";
pub const SMART_SECTION_PROACTIVE_ID: &str = "__smart_proactive__";
pub const SMART_SECTION_IDLE_ID: &str = "__smart_idle__";

/// A chat nobody touched for this long is sleeping.
pub const IDLE_SESSION_CUTOFF_MS: i64 = 24 * 60 * 60 * 1_000;

/// Variants are in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartSection {
    Unread,
    Active,
    Proactive,
    Idle,
}

impl SmartSection {
    pub const DISPLAY_ORDER: [Self; 4] = [Self::Unread, Self::Active, Self::Proactive, Self::Idle];

    pub fn from_id(id: &str) -> Option<Self> {
        Self::DISPLAY_ORDER
            .into_iter()
            .find(|section| section.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Unread => SMART_SECTION_UNREAD_ID,
            Self::Active => SMART_SECTION_ACTIVE_ID,
            Self::Proactive => SMART_SECTION_PROACTIVE_ID,
            Self::Idle => SMART_SECTION_IDLE_ID,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unread => "Unread",
            Self::Active => "Active",
            Self::Proactive => "Proactive",
            Self::Idle => "Idle",
        }
    }

    pub fn collapsed_by_default(self) -> bool {
        self == Self::Idle
    }
}

pub fn is_smart_section_id(id: &str) -> bool {
    SmartSection::from_id(id).is_some()
}

/// Which smart sections the user turned on. The default is everything off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AllSidebarSmartSectionsConfig {
    pub enabled: bool,
    pub unread: bool,
    pub proactive: bool,
    pub idle: bool,
}

impl AllSidebarSmartSectionsConfig {
    /// Smart sections only split the plain `All` list. The unread-only filter stays flat, and
    /// so does a config with no section on, which would leave a lone `Active` header.
    pub fn applies_to(self, workspace_id: &str, view: WorkspaceView, unread_only: bool) -> bool {
        self.enabled
            && (self.unread || self.proactive || self.idle)
            && workspace_id == ALL_WORKSPACES_ID
            && view == WorkspaceView::All
            && !unread_only
    }

    /// Whether `section` is on screen when it has chats. `Active` takes every chat the other
    /// sections leave over, so it has no switch of its own.
    pub fn shows(self, section: SmartSection) -> bool {
        self.enabled
            && match section {
                SmartSection::Unread => self.unread,
                SmartSection::Active => true,
                SmartSection::Proactive => self.proactive,
                SmartSection::Idle => self.idle,
            }
    }

    /// The one section a chat belongs to. Unread wins, so an alert never hides in another one.
    pub fn section_for(self, unread: bool, proactive: bool, idle_sleeping: bool) -> SmartSection {
        if unread && self.shows(SmartSection::Unread) {
            SmartSection::Unread
        } else if proactive && self.shows(SmartSection::Proactive) {
            SmartSection::Proactive
        } else if idle_sleeping && self.shows(SmartSection::Idle) {
            SmartSection::Idle
        } else {
            SmartSection::Active
        }
    }
}
