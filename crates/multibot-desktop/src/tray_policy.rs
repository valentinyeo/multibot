//! Decides when closing a window hides Multibot to the tray instead of ending it. The native icon
//! lives in `windows_tray.rs`; this part compiles everywhere so Linux CI tests it.

use crate::app::MultibotView;
use crate::state::SharedAppStore;
use gpui_kit::{App, Context, Window};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Default)]
pub(crate) struct TrayState {
    /// True only while Windows shows the icon. The tray thread owns the writes.
    pub ready: Arc<AtomicBool>,
    pub explicit_quit: bool,
    #[cfg(windows)]
    pub icon: Option<crate::windows_tray::TrayIcon>,
}

/// Without a working icon a hidden window could never be reached again, so it closes instead.
pub(crate) fn should_hide_to_tray_on_close(
    keep_running_in_tray: bool,
    open_window_count: usize,
    explicit_quit: bool,
    tray_ready: bool,
) -> bool {
    keep_running_in_tray && open_window_count <= 1 && !explicit_quit && tray_ready
}

/// Ends the app for real, even when closing the window would hide it.
pub(crate) fn quit_app(cx: &mut App) {
    cx.global_mut::<SharedAppStore>().tray.explicit_quit = true;
    cx.quit();
}

impl MultibotView {
    /// Returns true when the closing window was hidden and must stay open.
    pub(crate) fn hide_to_tray(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let store = cx.global::<SharedAppStore>();
        if !should_hide_to_tray_on_close(
            store.settings.keep_running_in_tray,
            store.window_count,
            store.tray.explicit_quit,
            store.tray.ready.load(Ordering::SeqCst),
        ) {
            return false;
        }
        #[cfg(windows)]
        if !crate::windows_tray::hide_window(window, cx) {
            return false;
        }
        #[cfg(not(windows))]
        let _ = window;
        // A hidden window must not keep the microphone open.
        self.voice.cancel();
        if self.voice_call.phase.is_active() {
            self.end_voice_call(cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::should_hide_to_tray_on_close;

    #[test]
    fn hides_only_the_last_window_with_the_setting_on_and_a_working_icon() {
        for keep in [false, true] {
            for windows in [0, 1, 2, 3] {
                for quitting in [false, true] {
                    for ready in [false, true] {
                        let expected = matches!(
                            (keep, windows, quitting, ready),
                            (true, 0 | 1, false, true)
                        );
                        assert_eq!(
                            should_hide_to_tray_on_close(keep, windows, quitting, ready),
                            expected,
                            "keep={keep} windows={windows} quitting={quitting} ready={ready}"
                        );
                    }
                }
            }
        }
    }
}
