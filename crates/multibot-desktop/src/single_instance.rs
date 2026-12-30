//! Keeps Multibot to one desktop process per Windows user session. A second launch focuses the
//! window that is already open and exits. The launch policy and the names compile everywhere so
//! Linux CI tests them.

#[cfg(windows)]
pub(crate) use native::begin;
#[cfg(windows)]
pub(crate) use native::release;

use multibot_updater::{RELAUNCH_ARG, UPDATE_READY_ARG, is_cli_flag};

/// Lets a test copy run next to the installed app.
#[cfg(windows)]
const KEY_ENV: &str = "MULTIBOT_SINGLE_INSTANCE_KEY";
const DEFAULT_KEY: &str = "MultibotDesktopSingleInstance";
const WINDOW_CLASS: &str = "MultibotSingleInstanceWindow";
/// Windows caps window class names at 256 characters.
const MAX_KEY_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SingleInstanceMode {
    /// Ignores other instances.
    Bypass,
    /// Started by a running instance that quits soon, so it waits for that one instead of exiting.
    Handoff,
    /// Exits when another instance runs.
    Enforce,
}

impl SingleInstanceMode {
    pub(crate) fn from_args(args: &[String]) -> Self {
        let has = |flag| args.iter().any(|arg| is_cli_flag(arg, flag));
        if crate::is_smoke_test_launch(args) {
            Self::Bypass
        } else if has(UPDATE_READY_ARG) || has(RELAUNCH_ARG) {
            Self::Handoff
        } else {
            Self::Enforce
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InstanceNames {
    mutex: String,
    window_class: String,
}

impl InstanceNames {
    fn new(key_override: Option<&str>) -> Self {
        let key: String = key_override
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(MAX_KEY_CHARS)
            .collect();
        if key.is_empty() || key == DEFAULT_KEY {
            return Self {
                mutex: format!("Local\\{DEFAULT_KEY}"),
                window_class: WINDOW_CLASS.into(),
            };
        }
        Self {
            mutex: format!("Local\\{key}"),
            window_class: format!("{WINDOW_CLASS}_{key}"),
        }
    }
}

#[cfg(windows)]
mod native {
    use super::{InstanceNames, KEY_ENV, SingleInstanceMode};
    use gpui_kit::{App, Global};
    use std::{
        cell::OnceCell,
        ptr::{null, null_mut},
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc::{SyncSender, sync_channel},
        },
        thread::JoinHandle,
        time::{Duration, Instant},
    };
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT,
            WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
        },
        UI::WindowsAndMessaging::*,
    };

    const WM_ACTIVATE_INSTANCE: u32 = WM_APP + 1;
    const WM_SHUTDOWN: u32 = WM_APP + 2;
    const CLAIM_ATTEMPTS: u32 = 30;
    const CLAIM_RETRY: Duration = Duration::from_millis(50);
    const HANDOFF_TIMEOUT: Duration = Duration::from_secs(20);
    /// Bounds how long quitting waits for a handoff that is still pending.
    const HANDOFF_SLICE_MS: u32 = 50;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    /// A mutex the current thread owns. The raw handle keeps it from moving to another thread,
    /// because Windows only lets the owning thread release it.
    struct OwnedMutex(HANDLE);

    impl Drop for OwnedMutex {
        fn drop(&mut self) {
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }

    enum Claim {
        Owned(OwnedMutex),
        Duplicate,
        Unavailable,
    }

    /// Takes the mutex or signals the instance that has it. Each retry asks for the mutex again,
    /// so a launch while the old instance quits becomes the new one.
    fn claim(names: &InstanceNames) -> Claim {
        let mutex_name = wide(&names.mutex);
        for attempt in 0..CLAIM_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(CLAIM_RETRY);
            }
            let (handle, error) =
                unsafe { (CreateMutexW(null(), 1, mutex_name.as_ptr()), GetLastError()) };
            if handle.is_null() {
                return Claim::Unavailable;
            }
            if error != ERROR_ALREADY_EXISTS {
                return Claim::Owned(OwnedMutex(handle));
            }
            unsafe { CloseHandle(handle) };
            if signal_running_instance(names) {
                return Claim::Duplicate;
            }
        }
        Claim::Duplicate
    }

    fn find_activation_window(names: &InstanceNames) -> HWND {
        let class = wide(&names.window_class);
        unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), class.as_ptr(), null()) }
    }

    fn signal_running_instance(names: &InstanceNames) -> bool {
        let hwnd = find_activation_window(names);
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            // Windows let the user's click give this process the right to take the foreground.
            // Pass it on, or the running instance only flashes in the taskbar.
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            AllowSetForegroundWindow(pid);
            PostMessageW(hwnd, WM_ACTIVATE_INSTANCE, 0, 0) != 0
        }
    }

    fn wait_for_handoff(names: &InstanceNames, stop: &AtomicBool) -> Option<OwnedMutex> {
        let mutex_name = wide(&names.mutex);
        let handle = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        let deadline = Instant::now() + HANDOFF_TIMEOUT;
        while !stop.load(Ordering::SeqCst) && Instant::now() < deadline {
            match unsafe { WaitForSingleObject(handle, HANDOFF_SLICE_MS) } {
                // Abandoned means the old instance died without releasing it. It is ours too.
                WAIT_OBJECT_0 | WAIT_ABANDONED => return Some(OwnedMutex(handle)),
                WAIT_TIMEOUT => {}
                _ => break,
            }
        }
        // An open handle would make every later launch look like a duplicate.
        unsafe { CloseHandle(handle) };
        None
    }

    #[derive(Default)]
    struct Shared {
        stop: AtomicBool,
        /// 0 until the activation window exists.
        hwnd: AtomicUsize,
    }

    /// Owns the thread that holds the mutex and the activation window. Dropping it gives up both
    /// before returning.
    pub(super) struct SingleInstanceGuard {
        shared: Arc<Shared>,
        thread: Option<JoinHandle<()>>,
    }

    impl Global for SingleInstanceGuard {}

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            // `serve` publishes the window and then reads `stop`, so one side always sees the other.
            self.shared.stop.store(true, Ordering::SeqCst);
            let hwnd = self.shared.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                unsafe { PostMessageW(hwnd as HWND, WM_SHUTDOWN, 0, 0) };
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn spawn_owner(run: impl FnOnce(&Shared) + Send + 'static) -> Option<SingleInstanceGuard> {
        let shared = Arc::new(Shared::default());
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("multibot-single-instance".into())
            .spawn(move || run(&thread_shared))
            .ok()?;
        Some(SingleInstanceGuard {
            shared,
            thread: Some(thread),
        })
    }

    pub(super) enum AcquireOutcome {
        Primary(SingleInstanceGuard),
        DuplicateSignaled,
        /// Windows refused the mutex or the window. The app starts anyway.
        Unguarded,
    }

    enum Report {
        Listening,
        Duplicate,
    }

    pub(super) fn acquire(
        names: InstanceNames,
        activations: UnboundedSender<()>,
    ) -> AcquireOutcome {
        let (report_tx, report_rx) = sync_channel(1);
        let guard = spawn_owner(move |shared| match claim(&names) {
            Claim::Owned(_mutex) => serve(&names, shared, activations, Some(report_tx)),
            Claim::Duplicate => {
                let _ = report_tx.send(Report::Duplicate);
            }
            Claim::Unavailable => {}
        });
        match (guard, report_rx.recv()) {
            (Some(guard), Ok(Report::Listening)) => AcquireOutcome::Primary(guard),
            (_, Ok(Report::Duplicate)) => AcquireOutcome::DuplicateSignaled,
            _ => AcquireOutcome::Unguarded,
        }
    }

    pub(super) fn hand_off(
        names: InstanceNames,
        activations: UnboundedSender<()>,
    ) -> Option<SingleInstanceGuard> {
        spawn_owner(move |shared| {
            if let Some(_mutex) = wait_for_handoff(&names, &shared.stop) {
                serve(&names, shared, activations, None);
            }
        })
    }

    thread_local! {
        static ACTIVATIONS: OnceCell<UnboundedSender<()>> = const { OnceCell::new() };
    }

    /// Runs the activation window until the guard drops. Returns at once without reporting when
    /// Windows refuses the window.
    fn serve(
        names: &InstanceNames,
        shared: &Shared,
        activations: UnboundedSender<()>,
        report: Option<SyncSender<Report>>,
    ) {
        ACTIVATIONS.with(|slot| {
            let _ = slot.set(activations);
        });
        let class_name = wide(&names.window_class);
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(activation_proc),
                hInstance: instance,
                lpszClassName: class_name.as_ptr(),
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            shared.hwnd.store(hwnd as usize, Ordering::SeqCst);
            if shared.stop.load(Ordering::SeqCst) {
                DestroyWindow(hwnd);
            }
            if let Some(report) = report {
                let _ = report.send(Report::Listening);
            }
            let mut message = MSG::default();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }
    }

    unsafe extern "system" fn activation_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_ACTIVATE_INSTANCE => ACTIVATIONS.with(|slot| {
                if let Some(activations) = slot.get() {
                    let _ = activations.send(());
                }
            }),
            WM_SHUTDOWN => unsafe {
                DestroyWindow(hwnd);
            },
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
        0
    }

    /// This process's place among the instances, from before GPUI starts until `attach`.
    /// Launches in between are buffered.
    pub(crate) struct Instance {
        names: InstanceNames,
        mode: SingleInstanceMode,
        guard: Option<SingleInstanceGuard>,
        activations_tx: UnboundedSender<()>,
        activations_rx: UnboundedReceiver<()>,
    }

    /// Returns `None` when another instance took this launch and the process must exit.
    pub(crate) fn begin(mode: SingleInstanceMode) -> Option<Instance> {
        let names = InstanceNames::new(std::env::var(KEY_ENV).ok().as_deref());
        let (activations_tx, activations_rx) = unbounded_channel();
        let guard = match mode {
            SingleInstanceMode::Bypass | SingleInstanceMode::Handoff => None,
            SingleInstanceMode::Enforce => match acquire(names.clone(), activations_tx.clone()) {
                AcquireOutcome::Primary(guard) => Some(guard),
                AcquireOutcome::DuplicateSignaled => return None,
                AcquireOutcome::Unguarded => None,
            },
        };
        Some(Instance {
            names,
            mode,
            guard,
            activations_tx,
            activations_rx,
        })
    }

    impl Instance {
        /// Call once the window is open. A handoff only starts to wait here, so an update that
        /// crashes earlier leaves the old instance in charge.
        pub(crate) fn attach(self, cx: &mut App) {
            let Self {
                names,
                mode,
                guard,
                activations_tx,
                mut activations_rx,
            } = self;
            let guard = match mode {
                SingleInstanceMode::Handoff => hand_off(names, activations_tx),
                SingleInstanceMode::Bypass | SingleInstanceMode::Enforce => guard,
            };
            let Some(guard) = guard else {
                return;
            };
            cx.set_global(guard);
            cx.spawn(async move |cx| {
                while activations_rx.recv().await.is_some() {
                    cx.update(|cx| {
                        crate::windows_tray::restore_window(cx);
                    });
                }
            })
            .detach();
        }
    }

    /// Lets the next launch or the waiting new version take over.
    pub(crate) fn release(cx: &mut App) {
        if cx.has_global::<SingleInstanceGuard>() {
            drop(cx.remove_global::<SingleInstanceGuard>());
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const WAIT: Duration = Duration::from_secs(5);

        fn names(test: &str) -> InstanceNames {
            InstanceNames::new(Some(&format!("test-{}-{test}", std::process::id())))
        }

        fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
            let deadline = Instant::now() + WAIT;
            while !condition() {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn primary(names: &InstanceNames) -> (SingleInstanceGuard, UnboundedReceiver<()>) {
            let (tx, rx) = unbounded_channel();
            match acquire(names.clone(), tx) {
                AcquireOutcome::Primary(guard) => (guard, rx),
                AcquireOutcome::DuplicateSignaled => panic!("another instance holds {names:?}"),
                AcquireOutcome::Unguarded => panic!("Windows refused {names:?}"),
            }
        }

        fn assert_duplicate(names: &InstanceNames) {
            let (tx, _rx) = unbounded_channel();
            assert!(matches!(
                acquire(names.clone(), tx),
                AcquireOutcome::DuplicateSignaled
            ));
        }

        #[test]
        fn a_second_launch_activates_the_first() {
            let names = names("duplicate");
            let (_guard, mut activations) = primary(&names);
            assert!(!find_activation_window(&names).is_null());
            assert!(activations.try_recv().is_err());

            assert_duplicate(&names);
            eventually("the activation", || activations.try_recv().is_ok());
        }

        #[test]
        fn dropping_the_guard_lets_the_next_launch_in() {
            let names = names("release");
            let (guard, _activations) = primary(&names);
            drop(guard);
            assert!(find_activation_window(&names).is_null());

            let (_guard, mut activations) = primary(&names);
            assert_duplicate(&names);
            eventually("the activation", || activations.try_recv().is_ok());
        }

        #[test]
        fn a_handoff_takes_over_once_the_old_instance_quits() {
            let names = names("handoff");
            let (old, mut old_activations) = primary(&names);
            let (tx, mut new_activations) = unbounded_channel();
            let _new = hand_off(names.clone(), tx).unwrap();

            std::thread::sleep(Duration::from_millis(200));
            assert_duplicate(&names);
            eventually("the old activation", || old_activations.try_recv().is_ok());
            assert!(new_activations.try_recv().is_err());

            drop(old);
            eventually("the takeover", || !find_activation_window(&names).is_null());
            assert_duplicate(&names);
            eventually("the new activation", || new_activations.try_recv().is_ok());
        }

        #[test]
        fn quitting_during_a_handoff_does_not_wait_for_it() {
            let names = names("cancel");
            let (_old, _activations) = primary(&names);
            let (tx, _rx) = unbounded_channel();
            let new = hand_off(names, tx).unwrap();
            std::thread::sleep(Duration::from_millis(100));

            let started = Instant::now();
            drop(new);
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(args: &[&str]) -> SingleInstanceMode {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        SingleInstanceMode::from_args(&args)
    }

    #[test]
    fn launch_flags_pick_the_mode() {
        use SingleInstanceMode::*;
        for (args, expected) in [
            (&[][..], Enforce),
            (&["--gpu=warp"], Enforce),
            (&["--relaunched"], Enforce),
            (&["--update-ready"], Handoff),
            (&["--update-ready=1"], Handoff),
            (&["--gpu=warp", "--relaunch"], Handoff),
            (&["--relaunch=1"], Handoff),
            (&["--smoke-test"], Bypass),
            (&["--update-ready", "--smoke-test"], Bypass),
        ] {
            assert_eq!(mode(args), expected, "{args:?}");
        }
    }

    #[test]
    fn names_default_without_a_usable_key() {
        for key in [None, Some(""), Some("\\ /é"), Some(DEFAULT_KEY)] {
            let names = InstanceNames::new(key);
            assert_eq!(names.mutex, "Local\\MultibotDesktopSingleInstance");
            assert_eq!(names.window_class, "MultibotSingleInstanceWindow");
        }
    }

    #[test]
    fn names_carry_a_sanitized_key() {
        let names = InstanceNames::new(Some("Global\\ci run-1_ü"));
        assert_eq!(names.mutex, "Local\\Globalcirun-1_");
        assert_eq!(
            names.window_class,
            "MultibotSingleInstanceWindow_Globalcirun-1_"
        );
        let long = InstanceNames::new(Some(&"k".repeat(500)));
        assert_eq!(long.mutex, format!("Local\\{}", "k".repeat(MAX_KEY_CHARS)));
    }
}
