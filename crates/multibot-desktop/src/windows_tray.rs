//! The Windows tray icon. It runs on its own thread, which sleeps in `GetMessageW` until the user
//! touches the icon.

use crate::browser_pane::{native::follow_parent_visibility, windows::parent_handle};
use crate::state::SharedAppStore;
use crate::tray_policy::quit_app;
use gpui_kit::{AnyWindowHandle, App, Window};
use std::{
    cell::OnceCell,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::JoinHandle,
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_TRAY_SHUTDOWN: u32 = WM_APP + 2;
/// The icon's id in `assets/multibot.rc`.
const APP_ICON_ID: usize = 1;
const MENU_RESTORE: usize = 1;
const MENU_QUIT: usize = 2;

#[derive(Debug, Clone, Copy)]
enum TrayAction {
    Restore,
    Quit,
}

/// Owns the tray thread. Dropping it removes the icon before returning.
#[derive(Debug)]
pub(crate) struct TrayIcon {
    hwnd: usize,
    thread: Option<JoinHandle<()>>,
}

impl TrayIcon {
    fn start(ready: Arc<AtomicBool>, actions: UnboundedSender<TrayAction>) -> Option<Self> {
        let (hwnd_tx, hwnd_rx) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("multibot-tray".into())
            .spawn(move || run_tray_thread(ready, actions, hwnd_tx))
            .ok()?;
        Some(Self {
            hwnd: hwnd_rx.recv().ok()?,
            thread: Some(thread),
        })
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe { PostMessageW(self.hwnd as HWND, WM_TRAY_SHUTDOWN, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Adds or removes the icon so it matches the saved setting.
pub(crate) fn sync_icon(cx: &mut App) {
    let store = cx.global::<SharedAppStore>();
    if !store.settings.keep_running_in_tray {
        remove_icon(cx);
        return;
    }
    if store.tray.icon.is_some() {
        return;
    }
    let (actions_tx, mut actions_rx) = unbounded_channel();
    let icon = TrayIcon::start(store.tray.ready.clone(), actions_tx);
    cx.global_mut::<SharedAppStore>().tray.icon = icon;
    cx.spawn(async move |cx| {
        while let Some(action) = actions_rx.recv().await {
            match action {
                TrayAction::Quit => cx.update(quit_app),
                TrayAction::Restore => cx.update(|cx| {
                    restore_window(cx);
                }),
            }
        }
    })
    .detach();
}

/// Brings a window back from the tray, the taskbar or behind other apps, and returns it. The window
/// appears after the current app update.
pub(crate) fn restore_window(cx: &mut App) -> Option<AnyWindowHandle> {
    let handle = cx
        .active_window()
        .or_else(|| cx.windows().into_iter().next())?;
    let hwnd = handle
        .update(cx, |_, window, _| parent_handle(window))
        .ok()?;
    cx.spawn(async move |cx| {
        if let Some(hwnd) = hwnd {
            set_window_shown(hwnd, true);
        }
        // Activation puts the cursor back in the composer.
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
    })
    .detach();
    Some(handle)
}

pub(crate) fn remove_icon(cx: &mut App) {
    if cx.has_global::<SharedAppStore>() {
        cx.global_mut::<SharedAppStore>().tray.icon = None;
    }
}

/// Returns false when the window has no native handle, so the caller can close it normally.
pub(crate) fn hide_window(window: &Window, cx: &mut App) -> bool {
    let Some(hwnd) = parent_handle(window) else {
        return false;
    };
    cx.spawn(async move |_| set_window_shown(hwnd, false))
        .detach();
    true
}

/// `ShowWindow` calls back into GPUI before it returns, so never call this inside an app update.
fn set_window_shown(hwnd: usize, shown: bool) {
    unsafe {
        let command = if !shown {
            SW_HIDE
        } else if IsIconic(hwnd as HWND) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        ShowWindow(hwnd as HWND, command);
        // Showing a window that is already visible leaves it behind other apps.
        if shown {
            SetForegroundWindow(hwnd as HWND);
        }
    }
    follow_parent_visibility(hwnd);
}

struct Tray {
    hwnd: HWND,
    icon: HICON,
    taskbar_created: u32,
    ready: Arc<AtomicBool>,
    actions: UnboundedSender<TrayAction>,
}

thread_local! {
    static TRAY: OnceCell<Tray> = const { OnceCell::new() };
}

impl Tray {
    fn icon_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip("Multibot".encode_utf16()) {
            *slot = unit;
        }
        data
    }

    /// Windows also announces a new taskbar when only the display scale changed. The old icon is
    /// still there then, and adding it twice fails, so remove it first.
    fn register(&self) -> bool {
        let data = self.icon_data();
        let added = unsafe {
            Shell_NotifyIconW(NIM_DELETE, &data);
            Shell_NotifyIconW(NIM_ADD, &data) != 0
        };
        self.ready.store(added, Ordering::SeqCst);
        added
    }

    fn send(&self, action: TrayAction) {
        let _ = self.actions.send(action);
    }

    fn handle(&self, message: u32, lparam: LPARAM) -> bool {
        match message {
            WM_TRAY_ICON => match lparam as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => self.send(TrayAction::Restore),
                WM_RBUTTONUP | WM_CONTEXTMENU => self.show_menu(),
                _ => {}
            },
            WM_TRAY_SHUTDOWN => unsafe {
                DestroyWindow(self.hwnd);
            },
            // Only another program sends this, for example `taskkill`. Losing the icon alone
            // would strand a hidden window.
            WM_CLOSE => self.send(TrayAction::Quit),
            WM_DESTROY => {
                self.ready.store(false, Ordering::SeqCst);
                unsafe {
                    Shell_NotifyIconW(NIM_DELETE, &self.icon_data());
                    PostQuitMessage(0);
                }
            }
            _ if message == self.taskbar_created => {
                if !self.register() {
                    self.send(TrayAction::Restore);
                }
            }
            _ => return false,
        }
        true
    }

    fn show_menu(&self) {
        let picked = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(
                menu,
                MF_STRING,
                MENU_RESTORE,
                windows_sys::w!("Restore Multibot"),
            );
            AppendMenuW(menu, MF_STRING, MENU_QUIT, windows_sys::w!("Quit Multibot"));
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor);
            // Without the foreground call and the empty message, a click elsewhere leaves the
            // menu open.
            SetForegroundWindow(self.hwnd);
            let picked = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                0,
                self.hwnd,
                null(),
            );
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            picked as usize
        };
        match picked {
            MENU_RESTORE => self.send(TrayAction::Restore),
            MENU_QUIT => self.send(TrayAction::Quit),
            _ => {}
        }
    }
}

fn run_tray_thread(
    ready: Arc<AtomicBool>,
    actions: UnboundedSender<TrayAction>,
    hwnd_tx: SyncSender<usize>,
) {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class_name = windows_sys::w!("MultibotTrayMessageWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_proc),
            hInstance: instance,
            lpszClassName: class_name,
            ..Default::default()
        };
        // Fails when the setting is turned on a second time; the first class still works.
        RegisterClassW(&class);
        // A hidden top-level window, not `HWND_MESSAGE`: message-only windows never receive the
        // `TaskbarCreated` broadcast.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            class_name,
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        let own_icon = LoadImageW(
            instance,
            APP_ICON_ID as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        );
        TRAY.with(|tray| {
            let tray = tray.get_or_init(|| Tray {
                hwnd,
                icon: if own_icon.is_null() {
                    LoadIconW(null_mut(), IDI_APPLICATION)
                } else {
                    own_icon
                },
                taskbar_created: RegisterWindowMessageW(windows_sys::w!("TaskbarCreated")),
                ready,
                actions,
            });
            // Sent before the icon is added, so a slow Explorer never blocks the app.
            let _ = hwnd_tx.send(hwnd as usize);
            tray.register();
        });
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
        if !own_icon.is_null() {
            DestroyIcon(own_icon);
        }
    }
}

unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let handled = TRAY.with(|tray| tray.get().is_some_and(|tray| tray.handle(message, lparam)));
    if handled {
        0
    } else {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
}
