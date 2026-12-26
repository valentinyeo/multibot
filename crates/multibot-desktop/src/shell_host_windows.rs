use super::{
    ShellLaunchSpec, ShellShortcut, ShellViewportRect, compute_console_grid, console_paste_chunks,
    console_wheel_params, shell_hooks_needed, shell_mouse_hook_interested, shell_shortcut,
    windows_quote,
};
use anyhow::{Result, bail};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::{
    Arc, LazyLock, Mutex, Weak,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WAIT_OBJECT_0, WPARAM},
    Graphics::Gdi::ScreenToClient,
    System::{Console::*, JobObjects::*, LibraryLoader::GetModuleHandleW, Threading::*},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, SetFocus},
        WindowsAndMessaging::*,
    },
};

pub(super) struct Job(usize);
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
    }
}
#[derive(Default)]
pub(super) struct SpawnState {
    cancelled: bool,
    process: Option<Arc<Process>>,
}

#[derive(Default)]
pub(super) struct SpawnControl(pub(super) Arc<Mutex<SpawnState>>);

impl Drop for SpawnControl {
    fn drop(&mut self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.cancelled = true;
        if let Some(process) = &state.process {
            unsafe {
                TerminateProcess(process.0 as HANDLE, 0);
            }
        }
    }
}

pub(super) struct Process(usize);
impl Process {
    pub(super) fn wait(&self) {
        unsafe {
            WaitForSingleObject(self.0 as HANDLE, INFINITE);
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
    }
}

#[derive(Clone)]
struct VisibleShell {
    hwnd: usize,
    pid: u32,
    bracketed_paste: bool,
    shortcuts: tokio::sync::mpsc::UnboundedSender<gpui_kit::Keystroke>,
    urls: std::sync::mpsc::Sender<ConsoleClick>,
    pastes: std::sync::mpsc::Sender<ConsolePaste>,
    resizes: std::sync::mpsc::Sender<ConsoleResize>,
    text_input_focused: bool,
    confirming_kill: bool,
}

struct ConsolePaste {
    hwnd: usize,
    pid: u32,
    parent: usize,
    bracketed_paste: bool,
}

struct ConsoleResize {
    pid: u32,
    hwnd: usize,
    width: i32,
    height: i32,
}

struct ConsoleClick {
    hwnd: usize,
    pid: u32,
    x: i32,
    y: i32,
}

thread_local! {
    static URL_CLICK: Cell<bool> = const { Cell::new(false) };
    static FORWARDED: RefCell<HashMap<u32, usize>> = RefCell::new(HashMap::new());
}

static VISIBLE: LazyLock<Arc<Mutex<HashMap<usize, VisibleShell>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(HashMap::new())));
static HAS_VISIBLE_SHELL: AtomicBool = AtomicBool::new(false);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static HOOK_ERROR: AtomicU32 = AtomicU32::new(0);
static HOOKS: Mutex<Weak<InputHooks>> = Mutex::new(Weak::new());
const UPDATE_HOOKS: u32 = WM_APP + 1;

struct InputHooks {
    thread_id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InputHooks {
    fn shared() -> Result<Arc<Self>> {
        let mut shared = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hooks) = shared.upgrade() {
            return Ok(hooks);
        }
        let (ready, started) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("shell-input-hooks".into())
            .spawn(move || unsafe {
                let mut message = MSG::default();
                // PostThreadMessage requires a message queue before publishing the thread ID.
                PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                let _ = ready.send(GetCurrentThreadId());
                let mut keyboard: HHOOK = null_mut();
                let mut mouse: HHOOK = null_mut();
                while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                    if message.message == UPDATE_HOOKS {
                        if HAS_VISIBLE_SHELL.load(Ordering::Relaxed) {
                            if keyboard.is_null() {
                                keyboard = SetWindowsHookExW(
                                    WH_KEYBOARD_LL,
                                    Some(keyboard_hook),
                                    GetModuleHandleW(null()),
                                    0,
                                );
                                mouse = SetWindowsHookExW(
                                    WH_MOUSE_LL,
                                    Some(mouse_hook),
                                    GetModuleHandleW(null()),
                                    0,
                                );
                                if keyboard.is_null() || mouse.is_null() {
                                    HOOK_ERROR.store(
                                        windows_sys::Win32::Foundation::GetLastError(),
                                        Ordering::Relaxed,
                                    );
                                    UnhookWindowsHookEx(keyboard);
                                    UnhookWindowsHookEx(mouse);
                                    keyboard = null_mut();
                                    mouse = null_mut();
                                }
                            }
                        } else {
                            UnhookWindowsHookEx(keyboard);
                            UnhookWindowsHookEx(mouse);
                            keyboard = null_mut();
                            mouse = null_mut();
                            FORWARDED.with(|v| v.borrow_mut().clear());
                            URL_CLICK.set(false);
                        }
                    } else {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                UnhookWindowsHookEx(keyboard);
                UnhookWindowsHookEx(mouse);
            })?;
        let thread_id = started.recv()?;
        HOOK_THREAD_ID.store(thread_id, Ordering::Release);
        let hooks = Arc::new(Self {
            thread_id,
            thread: Some(thread),
        });
        *shared = Arc::downgrade(&hooks);
        Ok(hooks)
    }
}

impl Drop for InputHooks {
    fn drop(&mut self) {
        HOOK_THREAD_ID.store(0, Ordering::Release);
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn update_visible(update: impl FnOnce(&mut HashMap<usize, VisibleShell>)) {
    let mut visible = VISIBLE.lock().unwrap_or_else(|e| e.into_inner());
    update(&mut visible);
    let needed = shell_hooks_needed(visible.values().map(|shell| shell.hwnd));
    let changed = HAS_VISIBLE_SHELL.swap(needed, Ordering::Relaxed) != needed;
    drop(visible);
    if changed {
        unsafe {
            PostThreadMessageW(HOOK_THREAD_ID.load(Ordering::Acquire), UPDATE_HOOKS, 0, 0);
        }
    }
    let error = HOOK_ERROR.swap(0, Ordering::Relaxed);
    if error != 0 {
        eprintln!(
            "Could not install shell input hooks: {}",
            std::io::Error::from_raw_os_error(error as i32)
        );
    }
}

pub(super) struct NativeHost {
    pub(super) parent: usize,
    pub(super) job: Arc<Job>,
    _hooks: Arc<InputHooks>,
    pastes: std::sync::mpsc::Sender<ConsolePaste>,
}
impl NativeHost {
    pub(super) fn new(
        parent: usize,
        shortcuts: tokio::sync::mpsc::UnboundedSender<gpui_kit::Keystroke>,
        links: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> Result<Self> {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let job = Arc::new(Job(job as usize));
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job.0 as HANDLE,
                JobObjectExtendedLimitInformation,
                &info as *const _ as _,
                size_of_val(&info) as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            let hooks = InputHooks::shared()?;
            let (urls, requests) = std::sync::mpsc::channel::<ConsoleClick>();
            if let Err(error) = std::thread::Builder::new()
                .name("console-links".into())
                .spawn(move || {
                    for click in requests {
                        if let Some(url) = read_console_url(click) {
                            let _ = links.send(url);
                        }
                    }
                })
            {
                return Err(error.into());
            }
            let (pastes, requests) = std::sync::mpsc::channel::<ConsolePaste>();
            if let Err(error) = std::thread::Builder::new()
                .name("console-pastes".into())
                .spawn(move || {
                    for paste in requests {
                        if let Err(error) = paste_clipboard_to_console(paste) {
                            eprintln!("Could not paste into shell: {error}");
                        }
                    }
                })
            {
                return Err(error.into());
            }
            let (resizes, requests) = std::sync::mpsc::channel::<ConsoleResize>();
            if let Err(error) = std::thread::Builder::new()
                .name("console-resizes".into())
                .spawn(move || {
                    for resize in requests {
                        if let Err(error) = resize_console(resize) {
                            eprintln!("Could not resize shell console: {error}");
                        }
                    }
                })
            {
                return Err(error.into());
            }
            let host = Self {
                parent,
                job,
                _hooks: hooks,
                pastes,
            };
            update_visible(|visible| {
                visible.insert(
                    parent,
                    VisibleShell {
                        hwnd: 0,
                        pid: 0,
                        bracketed_paste: false,
                        shortcuts,
                        urls,
                        pastes: host.pastes.clone(),
                        resizes,
                        text_input_focused: false,
                        confirming_kill: false,
                    },
                );
            });
            Ok(host)
        }
    }
    pub(super) fn focus_visible(&self) {
        let hwnd = VISIBLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.parent)
            .map(|s| s.hwnd)
            .unwrap_or(0);
        unsafe {
            if hwnd != 0
                && IsWindowVisible(hwnd as HWND) != 0
                && GetAncestor(GetForegroundWindow(), GA_ROOT) == self.parent as HWND
                && !crate::browser_pane::native::has_focus(self.parent)
            {
                SetFocus(hwnd as HWND);
            }
        }
    }

    pub(super) fn set_text_input_focus(&self, focused: bool) {
        update_visible(|visible| {
            if let Some(shell) = visible.get_mut(&self.parent) {
                shell.text_input_focused = focused;
            }
        });
    }
    pub(super) fn set_kill_confirmation(&self, confirming: bool) {
        update_visible(|visible| {
            if let Some(shell) = visible.get_mut(&self.parent) {
                shell.confirming_kill = confirming;
            }
        });
    }
    pub(super) fn focus_parent(&self) {
        unsafe {
            SetFocus(self.parent as HWND);
        }
    }
}
impl Drop for NativeHost {
    fn drop(&mut self) {
        update_visible(|visible| {
            visible.remove(&self.parent);
        });
    }
}

#[path = "shell_host_windows/input.rs"]
mod input;
use input::*;

pub(super) struct EmbeddedShellHandle {
    pub(super) process: Arc<Process>,
    pub(super) generation: u64,
    hwnd: usize,
    pid: u32,
    bracketed_paste: bool,
    parent: usize,
    visible: bool,
    rect: Option<ShellViewportRect>,
    _job: Arc<Job>,
}
impl EmbeddedShellHandle {
    pub(super) fn focus(&self) {
        if self.visible {
            unsafe {
                SetFocus(self.hwnd as HWND);
            }
        }
    }

    pub(super) fn reconcile(
        &mut self,
        parent: usize,
        active: bool,
        rect: Option<ShellViewportRect>,
        focus_on_show: bool,
    ) {
        unsafe {
            if !active {
                if self.visible {
                    ShowWindow(self.hwnd as HWND, SW_HIDE);
                    self.visible = false;
                    update_visible(|visible| {
                        if let Some(shell) = visible.get_mut(&parent)
                            && shell.hwnd == self.hwnd
                        {
                            shell.hwnd = 0;
                        }
                    });
                }
                return;
            }
            let Some(rect) = rect.or(self.rect) else {
                return;
            };
            if rect.width == 0 || rect.height == 0 {
                self.reconcile(parent, false, None, false);
                return;
            }
            let resize = self.rect != Some(rect);
            if resize {
                SetWindowPos(
                    self.hwnd as HWND,
                    null_mut(),
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                self.rect = Some(rect);
            }
            if !self.visible {
                ShowWindow(self.hwnd as HWND, SW_SHOWNA);
                self.visible = true;
                if focus_on_show {
                    self.focus();
                }
                update_visible(|visible| {
                    if let Some(shell) = visible.get_mut(&parent) {
                        shell.hwnd = self.hwnd;
                        shell.pid = self.pid;
                        shell.bracketed_paste = self.bracketed_paste;
                    }
                });
            }
            if resize {
                {
                    let visible = VISIBLE.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(shell) = visible.get(&parent) {
                        let _ = shell.resizes.send(ConsoleResize {
                            pid: self.pid,
                            hwnd: self.hwnd,
                            width: rect.width,
                            height: rect.height,
                        });
                    }
                }
            }
        }
    }
}
impl Drop for EmbeddedShellHandle {
    fn drop(&mut self) {
        update_visible(|visible| {
            if let Some(shell) = visible.get_mut(&self.parent)
                && shell.hwnd == self.hwnd
            {
                shell.hwnd = 0;
            }
        });
        unsafe {
            ShowWindow(self.hwnd as HWND, SW_HIDE);
            TerminateProcess(self.process.0 as HANDLE, 0);
        }
    }
}

// AttachConsole affects the process, not the calling thread. Never attach two at once.
static CONSOLE_ATTACH: Mutex<()> = Mutex::new(());

pub(super) fn spawn(
    spec: ShellLaunchSpec,
    job: Arc<Job>,
    parent: usize,
    control: Arc<Mutex<SpawnState>>,
    day: bool,
) -> Result<EmbeddedShellHandle> {
    let command = std::iter::once(spec.program.as_str())
        .chain(spec.args.iter().map(String::as_str))
        .map(windows_quote)
        .collect::<Vec<_>>()
        .join(" ");
    let mut command: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
    // Outlives CreateProcessW below, which only borrows the pointer.
    let cwd: Option<Vec<u16>> = spec
        .cwd
        .as_deref()
        .filter(|cwd| std::path::Path::new(cwd).is_dir())
        .map(|cwd| cwd.encode_utf16().chain(Some(0)).collect());
    unsafe {
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE as u16,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let mut spawn_state = control.lock().unwrap_or_else(|e| e.into_inner());
        if spawn_state.cancelled {
            bail!("Shell connection cancelled");
        }
        if CreateProcessW(
            null(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_SUSPENDED,
            null(),
            cwd.as_ref().map_or(null(), |cwd| cwd.as_ptr()),
            &startup,
            &mut info,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let process = Arc::new(Process(info.hProcess as usize));
        spawn_state.process = Some(process.clone());
        drop(spawn_state);
        if AssignProcessToJobObject(job.0 as HANDLE, info.hProcess) == 0 {
            let error = std::io::Error::last_os_error();
            TerminateProcess(info.hProcess, 1);
            CloseHandle(info.hThread);
            return Err(error.into());
        }
        let resumed = ResumeThread(info.hThread);
        CloseHandle(info.hThread);
        if resumed == u32::MAX {
            TerminateProcess(info.hProcess, 1);
            bail!("Could not start the shell");
        }
        let mut hwnd = null_mut();
        {
            let _guard = CONSOLE_ATTACH.lock().unwrap_or_else(|e| e.into_inner());
            for _ in 0..50 {
                if control.lock().unwrap_or_else(|e| e.into_inner()).cancelled {
                    bail!("Shell connection cancelled");
                }
                FreeConsole();
                if AttachConsole(info.dwProcessId) != 0 {
                    hwnd = GetConsoleWindow();
                    let output = GetStdHandle(STD_OUTPUT_HANDLE);
                    let mut palette = CONSOLE_SCREEN_BUFFER_INFOEX::default();
                    palette.cbSize = size_of_val(&palette) as u32;
                    if GetConsoleScreenBufferInfoEx(output, &mut palette) != 0 {
                        // COLORREF is 0x00BBGGRR: Alabaster Paper on Day, obsidian on Night.
                        let (paper, ink) = if day {
                            (0x00F3F6F7, 0x001B1818)
                        } else {
                            (0x000D0D0D, 0x00F0E8E2)
                        };
                        palette.ColorTable[0] = paper;
                        palette.ColorTable[7] = ink;
                        palette.srWindow.Right += 1;
                        palette.srWindow.Bottom += 1;
                        SetConsoleScreenBufferInfoEx(output, &palette);
                    }
                    FreeConsole();
                    if !hwnd.is_null() {
                        break;
                    }
                }
                if WaitForSingleObject(info.hProcess, 100) == WAIT_OBJECT_0 {
                    break;
                }
            }
        }
        if hwnd.is_null() {
            TerminateProcess(info.hProcess, 1);
            bail!("The shell did not expose a native console window");
        }
        ShowWindow(hwnd, SW_HIDE);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        SetWindowLongPtrW(
            hwnd,
            GWL_STYLE,
            ((style
                & !(WS_CAPTION
                    | WS_THICKFRAME
                    | WS_BORDER
                    | WS_MINIMIZEBOX
                    | WS_MAXIMIZEBOX
                    | WS_VSCROLL
                    | WS_HSCROLL
                    | WS_SYSMENU
                    | WS_POPUP))
                | WS_CHILD) as isize,
        );
        windows_sys::Win32::Foundation::SetLastError(0);
        let previous = SetParent(hwnd, parent as HWND);
        if previous.is_null() && windows_sys::Win32::Foundation::GetLastError() != 0 {
            TerminateProcess(info.hProcess, 1);
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(EmbeddedShellHandle {
            process,
            generation: 0,
            hwnd: hwnd as usize,
            pid: info.dwProcessId,
            bracketed_paste: spec.bracketed_paste,
            parent,
            visible: false,
            rect: None,
            _job: job,
        })
    }
}
