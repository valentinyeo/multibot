use gpui_kit::{
    App, Hsla, Pixels, WindowAppearance,
    component::{Theme, ThemeMode},
    px, rgb,
};
use multibot_core::ThemePreference;
use std::cell::Cell;

/// Soft rounded geometry tokens shared by both looks.
pub const RADIUS_BUBBLE: Pixels = px(18.0);
pub const RADIUS_MODAL: Pixels = px(18.0);
pub const RADIUS_ROW: Pixels = px(12.0);
pub const RADIUS_CHIP: Pixels = px(9999.0);

/// The painted look. `Night` is the Muse / Grok Bot obsidian OLED palette and stays the
/// default; `Day` is the calm warm Alabaster Paper palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeLook {
    Night,
    Day,
}

impl ThemeLook {
    /// `System` follows the OS appearance; the other preferences pin a look.
    pub fn resolve(preference: ThemePreference, system: WindowAppearance) -> Self {
        match preference {
            ThemePreference::Night => Self::Night,
            ThemePreference::Day => Self::Day,
            ThemePreference::System => match system {
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Day,
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Night,
            },
        }
    }

    fn tokens(self) -> &'static Tokens {
        match self {
            Self::Night => &NIGHT,
            Self::Day => &DAY,
        }
    }
}

thread_local! {
    // GPUI renders on one thread; thread-local keeps parallel test threads apart.
    static ACTIVE_LOOK: Cell<ThemeLook> = const { Cell::new(ThemeLook::Night) };
}

pub fn active_look() -> ThemeLook {
    ACTIVE_LOOK.with(Cell::get)
}

pub fn is_day() -> bool {
    active_look() == ThemeLook::Day
}

/// Picks a one-off color for the live look (agent tints and similar non-token accents).
pub fn by_look(night: u32, day: u32) -> Hsla {
    rgb(match active_look() {
        ThemeLook::Night => night,
        ThemeLook::Day => day,
    })
    .into()
}

macro_rules! theme_tokens {
    ($($name:ident: $night:literal / $day:literal,)*) => {
        /// Every themed color as `0xRRGGBB`, one table per look.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) struct Tokens {
            $(pub(crate) $name: u32,)*
        }

        pub(crate) const NIGHT: Tokens = Tokens { $($name: $night,)* };
        pub(crate) const DAY: Tokens = Tokens { $($name: $day,)* };

        $(
            pub fn $name() -> Hsla {
                rgb(active_look().tokens().$name).into()
            }
        )*
    };
}

theme_tokens! {
    // Surfaces
    bg_canvas: 0x0D0D0D / 0xF7F6F3,
    bg_sidebar: 0x111111 / 0xF0EFEA,
    bg_surface: 0x1A1A1A / 0xFFFFFF,
    bg_user_bubble: 0x2B2B2B / 0xE9E7E0,
    bg_hover: 0x242424 / 0xEAE8E1,
    bg_active_row: 0x272727 / 0xE4E2DA,
    border_subtle: 0x2A2A2A / 0xE2DFD7,
    // Ink
    text_primary: 0xF2F2F2 / 0x18181B,
    text_secondary: 0xB4B4B4 / 0x3F3F46,
    text_muted: 0x828282 / 0x52525B,
    // Accents
    accent_green: 0x22C55E / 0x166534,
    accent_amber: 0xF59E0B / 0x92400E,
    accent_blue: 0x60A5FA / 0x1D4ED8,
    accent_red: 0xEF4444 / 0xB91C1C,
    danger_text: 0xFCA5A5 / 0xB91C1C,
    // Code
    code_inline_text: 0x93B8E8 / 0x1E40AF,
    code_inline_bg: 0x242830 / 0xEBE9E2,
    code_block_text: 0xB4C6DF / 0x27272A,
    code_block_bg: 0x111111 / 0xF4F3EE,
    code_bg: 0x141414 / 0xF4F3EE,
    chip_bg: 0x161616 / 0xF4F3EE,
    // Diffs and errors
    diff_added_bg: 0x1C4028 / 0xDCFCE7,
    diff_added_fg: 0x86EFAC / 0x166534,
    diff_removed_bg: 0x4A2024 / 0xFEE2E2,
    diff_removed_fg: 0xFCA5A5 / 0x991B1B,
    error_strip_bg: 0x3B181A / 0xFEF2F2,
    error_strip_border: 0x7F1D1D / 0xFCA5A5,
    // Composer controls
    control_bg: 0x262626 / 0xE9E7E0,
    control_hover: 0x333333 / 0xDEDBD2,
    control_fg: 0xD4D4D4 / 0x27272A,
    control_fg_muted: 0xA3A3A3 / 0x52525B,
    dictation_bg: 0x282828 / 0xE9E7E0,
    dictation_fg: 0xF5F5F5 / 0x18181B,
    // Composer attachments
    attachment_border: 0x303030 / 0xDCD9D0,
    attachment_border_hover: 0x525252 / 0xA1A1AA,
    file_badge_bg: 0x1F2430 / 0xDBEAFE,
    file_badge_fg: 0x93C5FD / 0x1D4ED8,
    remove_chip_bg: 0x181818 / 0xFFFFFF,
    remove_chip_border: 0x3A3A3A / 0xD4D0C6,
    remove_chip_hover_bg: 0x2D2D2D / 0xEAE8E1,
    remove_chip_hover_fg: 0xFFFFFF / 0x18181B,
    // Live voice call pill
    call_hangup_bg: 0xEF4444 / 0xB91C1C,
    call_hangup_fg: 0xFFFFFF / 0xFFFFFF,
    call_dot_active: 0xF2F2F2 / 0x18181B,
    call_dot_idle: 0x4A4A4A / 0xC9C6BD,
}

/// Dark rounded tile behind light favicons so they never vanish on Alabaster Paper.
pub fn favicon_backing_tile() -> Hsla {
    rgb(0x27272A).into()
}

/// Activates GPUI Kit's dark theme and tunes surface colors to match
/// Multibot's obsidian dark palette so built-in inputs, popovers, and
/// markdown views blend seamlessly.
pub fn apply_multibot_dark_theme(cx: &mut App) {
    ACTIVE_LOOK.with(|active| active.set(ThemeLook::Night));
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.background = bg_canvas();
    theme.sidebar = bg_sidebar();
    theme.secondary = bg_surface();
    theme.popover = bg_surface();
    theme.border = border_subtle();
    theme.input = border_subtle();
    theme.foreground = text_primary();
    theme.muted_foreground = text_muted();
    theme.link = accent_blue();
    theme.radius = px(12.0);
    theme.radius_lg = px(18.0);
    cx.refresh_windows();
}

/// Activates GPUI Kit's light theme tuned to the Alabaster Paper palette.
fn apply_multibot_day_theme(cx: &mut App) {
    ACTIVE_LOOK.with(|active| active.set(ThemeLook::Day));
    Theme::change(ThemeMode::Light, None, cx);
    Theme::update(cx, |theme| {
        theme.background = bg_canvas();
        theme.sidebar = bg_sidebar();
        theme.secondary = bg_surface();
        theme.popover = bg_surface();
        theme.border = border_subtle();
        theme.input = border_subtle();
        theme.foreground = text_primary();
        theme.muted_foreground = text_muted();
        theme.link = accent_blue();
        theme.radius = px(12.0);
        theme.radius_lg = px(18.0);
    });
}

/// Applies a saved preference app-wide and repaints every window. `system` is the OS
/// appearance, read only for [`ThemePreference::System`].
pub fn apply_theme_preference(
    preference: ThemePreference,
    system: WindowAppearance,
    cx: &mut App,
) -> ThemeLook {
    let look = ThemeLook::resolve(preference, system);
    match look {
        ThemeLook::Night => apply_multibot_dark_theme(cx),
        ThemeLook::Day => apply_multibot_day_theme(cx),
    }
    look
}

/// Keeps the native Windows title bar in step with the live look. gpui sets it from the OS
/// appearance only, so Day on a dark-mode OS would otherwise keep a dark title bar. On Night
/// the wanted value equals what gpui already applied, so no DWM call is made.
#[cfg(target_os = "windows")]
pub fn sync_native_title_bar(window: &gpui_kit::Window, applied: &mut Option<bool>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let dark = match active_look() {
        ThemeLook::Day => false,
        ThemeLook::Night => ThemeMode::from(window.appearance()).is_dark(),
    };
    if *applied == Some(dark) {
        return;
    }
    let Ok(RawWindowHandle::Win32(handle)) =
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    else {
        return;
    };
    let value = i32::from(dark);
    unsafe {
        DwmSetWindowAttribute(
            handle.hwnd.get() as _,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &value as *const i32 as *const _,
            size_of_val(&value) as u32,
        );
    }
    *applied = Some(dark);
}

#[cfg(test)]
#[path = "theme_tests.rs"]
mod tests;
