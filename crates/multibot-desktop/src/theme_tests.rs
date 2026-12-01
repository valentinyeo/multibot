use super::*;
use crate::app::MultibotView;
use crate::state::{MainSurface, SharedAppStore};
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, Entity, TestAppContext, WindowOptions};
use multibot_core::MultibotSettings;
use multibot_proto::{AgentKind, SessionSummary};
use std::sync::Arc;

fn luminance(hex: u32) -> f64 {
    let channel = |shift: u32| {
        let c = f64::from((hex >> shift) & 0xFF) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG 2.x contrast ratio between two `0xRRGGBB` colors.
fn contrast(a: u32, b: u32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn open_view(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, Entity<MultibotView>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    })
}

#[test]
fn night_stays_the_default_obsidian_oled_palette_byte_for_byte() {
    assert_eq!(active_look(), ThemeLook::Night);
    assert_eq!(ThemePreference::default(), ThemePreference::Night);
    for (token, legacy) in [
        (NIGHT.bg_canvas, 0x0D0D0D),
        (NIGHT.bg_sidebar, 0x111111),
        (NIGHT.bg_surface, 0x1A1A1A),
        (NIGHT.bg_user_bubble, 0x2B2B2B),
        (NIGHT.bg_hover, 0x242424),
        (NIGHT.bg_active_row, 0x272727),
        (NIGHT.border_subtle, 0x2A2A2A),
        (NIGHT.text_primary, 0xF2F2F2),
        (NIGHT.text_secondary, 0xB4B4B4),
        (NIGHT.text_muted, 0x828282),
        (NIGHT.accent_green, 0x22C55E),
        (NIGHT.accent_amber, 0xF59E0B),
        (NIGHT.accent_blue, 0x60A5FA),
        (NIGHT.accent_red, 0xEF4444),
        (NIGHT.code_inline_text, 0x93B8E8),
        (NIGHT.code_inline_bg, 0x242830),
        (NIGHT.code_block_text, 0xB4C6DF),
        (NIGHT.code_block_bg, 0x111111),
        (NIGHT.code_bg, 0x141414),
        (NIGHT.diff_added_bg, 0x1C4028),
        (NIGHT.diff_removed_bg, 0x4A2024),
        (NIGHT.control_bg, 0x262626),
        (NIGHT.dictation_bg, 0x282828),
    ] {
        assert_eq!(token, legacy);
    }
    assert_eq!(bg_canvas(), rgb(0x0D0D0D).into());
    assert_eq!(text_primary(), rgb(0xF2F2F2).into());
}

#[test]
fn day_alabaster_paper_tokens_meet_high_contrast() {
    assert_eq!(DAY.bg_canvas, 0xF7F6F3);
    assert_eq!(DAY.bg_sidebar, 0xF0EFEA);
    assert_eq!(DAY.bg_surface, 0xFFFFFF);
    assert_eq!(DAY.bg_user_bubble, 0xE9E7E0);
    assert_eq!(DAY.border_subtle, 0xE2DFD7);
    assert_eq!(DAY.text_primary, 0x18181B);
    assert_eq!(DAY.text_muted, 0x52525B);
    let surfaces = [
        DAY.bg_canvas,
        DAY.bg_sidebar,
        DAY.bg_surface,
        DAY.bg_user_bubble,
        DAY.bg_hover,
        DAY.bg_active_row,
    ];
    for surface in surfaces {
        assert!(contrast(DAY.text_primary, surface) >= 7.0, "{surface:06X}");
        for ink in [
            DAY.text_secondary,
            DAY.text_muted,
            DAY.accent_green,
            DAY.accent_amber,
            DAY.accent_blue,
            DAY.accent_red,
            DAY.danger_text,
            DAY.control_fg,
            DAY.control_fg_muted,
        ] {
            assert!(
                contrast(ink, surface) >= 4.5,
                "ink {ink:06X} on {surface:06X} is {:.2}:1",
                contrast(ink, surface)
            );
        }
    }
    for (ink, background) in [
        (DAY.code_inline_text, DAY.code_inline_bg),
        (DAY.code_block_text, DAY.code_block_bg),
        (DAY.code_block_text, DAY.code_bg),
        (DAY.diff_added_fg, DAY.diff_added_bg),
        (DAY.diff_removed_fg, DAY.diff_removed_bg),
        (DAY.danger_text, DAY.error_strip_bg),
        (DAY.file_badge_fg, DAY.file_badge_bg),
        (DAY.dictation_fg, DAY.dictation_bg),
        (DAY.control_fg, DAY.control_hover),
        (DAY.remove_chip_hover_fg, DAY.remove_chip_hover_bg),
    ] {
        assert!(
            contrast(ink, background) >= 4.5,
            "ink {ink:06X} on {background:06X} is {:.2}:1",
            contrast(ink, background)
        );
    }
}

#[test]
fn day_backgrounds_leave_no_dark_patches() {
    for background in [
        DAY.bg_canvas,
        DAY.bg_sidebar,
        DAY.bg_surface,
        DAY.bg_user_bubble,
        DAY.bg_hover,
        DAY.bg_active_row,
        DAY.code_inline_bg,
        DAY.code_block_bg,
        DAY.code_bg,
        DAY.chip_bg,
        DAY.diff_added_bg,
        DAY.diff_removed_bg,
        DAY.error_strip_bg,
        DAY.control_bg,
        DAY.control_hover,
        DAY.dictation_bg,
        DAY.file_badge_bg,
        DAY.remove_chip_bg,
        DAY.remove_chip_hover_bg,
    ] {
        assert!(
            luminance(background) >= 0.7,
            "{background:06X} is too dark for Alabaster Paper"
        );
    }
}

#[test]
fn system_preference_follows_the_os_appearance() {
    use gpui_kit::WindowAppearance::{Dark, Light, VibrantDark, VibrantLight};
    for (appearance, look) in [
        (Light, ThemeLook::Day),
        (VibrantLight, ThemeLook::Day),
        (Dark, ThemeLook::Night),
        (VibrantDark, ThemeLook::Night),
    ] {
        assert_eq!(ThemeLook::resolve(ThemePreference::System, appearance), look);
        assert_eq!(
            ThemeLook::resolve(ThemePreference::Day, appearance),
            ThemeLook::Day
        );
        assert_eq!(
            ThemeLook::resolve(ThemePreference::Night, appearance),
            ThemeLook::Night
        );
    }
}

#[gpui_kit::test]
fn ctrl_k_switches_day_night_and_system_and_persists(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.update_ui.settings_path_override = Some(path.clone());
        });
        let system_look = ThemeLook::resolve(ThemePreference::System, window.appearance());
        for (query, id, preference, look) in [
            (
                "Theme: Day",
                "pal-cmd-theme-day",
                ThemePreference::Day,
                ThemeLook::Day,
            ),
            (
                "Theme: Night",
                "pal-cmd-theme-night",
                ThemePreference::Night,
                ThemeLook::Night,
            ),
            (
                "Theme: System",
                "pal-cmd-theme-system",
                ThemePreference::System,
                system_look,
            ),
            (
                "Theme: Night",
                "pal-cmd-theme-night",
                ThemePreference::Night,
                ThemeLook::Night,
            ),
        ] {
            view.update(cx, |v, _| v.close_palette());
            window.render_frame(cx);
            window.press("ctrl-k", cx);
            window.input(query, cx);
            window.render_frame(cx);
            assert!(window.find(id).visible(), "Ctrl+K offers {id}");
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).settings.theme, preference);
            assert_eq!(cx.global::<SharedAppStore>().settings.theme, preference);
            assert_eq!(
                MultibotSettings::load_from(&path).unwrap().theme,
                preference
            );
            assert_eq!(active_look(), look);
            assert_eq!(
                gpui_kit::component::Theme::global(cx).mode.is_dark(),
                look == ThemeLook::Night
            );
            let canvas = match look {
                ThemeLook::Night => NIGHT.bg_canvas,
                ThemeLook::Day => DAY.bg_canvas,
            };
            assert_eq!(bg_canvas(), rgb(canvas).into());
            assert_eq!(gpui_kit::component::Theme::global(cx).background, bg_canvas());
        }
    })
    .unwrap();
    cx.update(apply_multibot_dark_theme);
}

#[gpui_kit::test]
fn no_theme_toggle_exists_in_the_window_chrome(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let appearance = window.appearance();
        for preference in [ThemePreference::Day, ThemePreference::Night] {
            for surface in [MainSurface::Chat, MainSurface::Inbox, MainSurface::Settings] {
                view.update(cx, |v, cx| {
                    v.set_theme_preference(preference, appearance, cx);
                    v.set_main_surface(surface);
                    cx.notify();
                });
                window.render_frame(cx);
                let elements = window.elements();
                assert!(!elements.is_empty());
                for element in elements {
                    let path = format!("{:?}", element.path()).to_lowercase();
                    let label = element.label().unwrap_or_default().to_lowercase();
                    for needle in ["theme", "dark mode", "light mode", "alabaster", "obsidian"] {
                        assert!(
                            !path.contains(needle) && !label.contains(needle),
                            "theme control in {surface:?} chrome: {path} {label}"
                        );
                    }
                }
            }
        }
    })
    .unwrap();
    cx.update(apply_multibot_dark_theme);
}

#[gpui_kit::test]
fn light_favicons_get_a_dark_tile_only_on_day(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let white = dir.path().join("white.png");
    std::fs::write(&white, include_bytes!("test_fixtures/favicon-white.png")).unwrap();
    let red = dir.path().join("red.png");
    std::fs::write(&red, include_bytes!("test_fixtures/favicon-red.png")).unwrap();
    let (handle, view) = open_view(cx);
    let (light_key, red_key) = view.update(cx, |v, cx| {
        v.connection.sessions = ["paper", "ember"]
            .into_iter()
            .enumerate()
            .map(|(i, id)| SessionSummary {
                id: id.into(),
                agent: AgentKind::Claude,
                title: id.into(),
                source_path: format!("/tmp/{id}.jsonl"),
                updated_at_ms: 5_000 - i as i64,
                ..Default::default()
            })
            .collect();
        let light_key = v.session_key_for(&v.connection.sessions[0]);
        let red_key = v.session_key_for(&v.connection.sessions[1]);
        let workspace = v
            .sidebar_state
            .workspace_store
            .create_workspace("Paper", None)
            .unwrap();
        for key in [&light_key, &red_key] {
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(key, &workspace.id);
        }
        v.sidebar_state.active_workspace_id = workspace.id;
        v.sidebar_state.favicon_dir_override = Some(dir.path().join("cache"));
        v.apply_session_favicon_file(&light_key, &white, cx).unwrap();
        v.apply_session_favicon_file(&red_key, &red, cx).unwrap();
        (light_key, red_key)
    });
    cx.update_window(handle, |_, window, cx| {
        let appearance = window.appearance();
        let tile = |key: &str| {
            gpui_kit::ElementId::Name(format!("sidebar-favicon-tile-{key}").into())
        };
        let image = |key: &str| gpui_kit::ElementId::Name(format!("sidebar-favicon-{key}").into());

        window.render_frame(cx);
        assert!(window.find(image(&light_key)).visible());
        assert!(window.try_find(tile(&light_key)).is_none(), "Night keeps icons as-is");

        view.update(cx, |v, cx| {
            v.set_theme_preference(ThemePreference::Day, appearance, cx)
        });
        window.render_frame(cx);
        let backing = window.find(tile(&light_key));
        assert!(backing.visible());
        assert_eq!(
            backing.bounds().size,
            gpui_kit::size(gpui_kit::px(16.0), gpui_kit::px(16.0))
        );
        assert!(window.find(image(&light_key)).visible());
        assert!(window.find(image(&red_key)).visible());
        assert!(window.try_find(tile(&red_key)).is_none(), "colorful icons stay bare");

        view.update(cx, |v, cx| {
            v.set_theme_preference(ThemePreference::Night, appearance, cx)
        });
        window.render_frame(cx);
        assert!(window.try_find(tile(&light_key)).is_none());
    })
    .unwrap();
    cx.update(apply_multibot_dark_theme);
}
