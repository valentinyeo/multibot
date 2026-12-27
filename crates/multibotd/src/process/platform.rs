//! Cross-platform process helpers for spawning without Windows console flashes,
//! probing PID liveness, and terminating child processes cleanly without extra crates.

use std::process::Stdio;
use std::time::Duration;

/// Suppresses console window popups when spawning child processes on Windows.
#[cfg(windows)]
pub(crate) fn apply_no_window(cmd: &mut tokio::process::Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

/// No-op on non-Windows platforms.
#[cfg(not(windows))]
pub(crate) fn apply_no_window(_cmd: &mut tokio::process::Command) {}

/// Suppresses console window popups for synchronous `std::process::Command` spawns on Windows.
#[cfg(windows)]
pub(crate) fn apply_no_window_std(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

/// No-op on non-Windows platforms.
#[cfg(not(windows))]
pub(crate) fn apply_no_window_std(_cmd: &mut std::process::Command) {}

/// The OpenSSH client. Explorer can start programs with a `PATH` that lost it.
#[cfg(windows)]
pub(crate) fn ssh_program() -> std::ffi::OsString {
    use std::path::PathBuf;
    let on_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("ssh.exe").is_file()));
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let candidates = [
        PathBuf::from(system_root).join(r"System32\OpenSSH\ssh.exe"),
        PathBuf::from(r"C:\Program Files\Git\usr\bin\ssh.exe"),
    ];
    if !on_path && let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
        return path.into_os_string();
    }
    "ssh".into()
}

/// The OpenSSH client.
#[cfg(not(windows))]
pub(crate) fn ssh_program() -> std::ffi::OsString {
    "ssh".into()
}

/// Returns whether a process with `pid` is currently alive.
pub(crate) fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        // One stat instead of spawning `kill` per record on a busy host.
        std::path::Path::new("/proc").join(pid.to_string()).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        // `kill -0`: ESRCH means gone, EPERM still means the process exists.
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(windows)]
    {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        const ERROR_ACCESS_DENIED: i32 = 5;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                desired_access: u32,
                inherit_handle: i32,
                process_id: u32,
            ) -> *mut std::ffi::c_void;
            fn GetExitCodeProcess(
                process: *mut std::ffi::c_void,
                exit_code: *mut u32,
            ) -> i32;
            fn CloseHandle(object: *mut std::ffi::c_void) -> i32;
        }

        // SAFETY: kernel32 FFI with a valid PID and stack pointer; non-null handles are closed.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return std::io::Error::last_os_error().raw_os_error()
                    == Some(ERROR_ACCESS_DENIED);
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Synchronously asks `pid` to exit (`SIGTERM` on Unix, `taskkill /PID <pid> /T /F` on Windows).
pub(crate) fn terminate_pid_sync(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-s", "TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("taskkill");
        apply_no_window_std(&mut cmd);
        let _ = cmd
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

/// Force-terminates a process tree asynchronously on non-Unix hosts, returning whether the command succeeded.
#[cfg(not(unix))]
pub(crate) async fn terminate_pid_force_async(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        let mut cmd = tokio::process::Command::new("taskkill");
        apply_no_window(&mut cmd);
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success())
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// Terminates `pid` for session stop (`SIGTERM`, waits `grace`, checks `kill -0`, then `SIGKILL`
/// on Unix; `taskkill /PID <pid> /T /F` with `CREATE_NO_WINDOW` on Windows).
pub(crate) async fn terminate_pid_after_grace(pid: u32, grace: Duration) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let pid_str = pid.to_string();
        let _ = tokio::process::Command::new("kill")
            .args(["-s", "TERM", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        tokio::time::sleep(grace).await;
        let still_alive = tokio::process::Command::new("kill")
            .args(["-0", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success());
        if still_alive {
            let _ = tokio::process::Command::new("kill")
                .args(["-s", "KILL", &pid_str])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = grace;
        let _ = terminate_pid_force_async(pid).await;
    }
}

/// Terminates `pid` gracefully (`SIGTERM`, polling `kill -0` up to `grace`, then `SIGKILL` on Unix;
/// `taskkill /PID <pid> /T /F` with `CREATE_NO_WINDOW` on Windows).
pub(crate) async fn terminate_pid_graceful(pid: u32, grace: Duration) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let pid_str = pid.to_string();
        let _ = tokio::process::Command::new("kill")
            .args(["-s", "TERM", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            let still_alive = tokio::process::Command::new("kill")
                .args(["-0", &pid_str])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await
                .is_ok_and(|status| status.success());
            if !still_alive {
                return;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25).min(deadline - now)).await;
        }
        let _ = tokio::process::Command::new("kill")
            .args(["-s", "KILL", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    #[cfg(not(unix))]
    {
        let _ = grace;
        let _ = terminate_pid_force_async(pid).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_pid_alive_reports_self_alive_and_zero_dead() {
        assert!(!is_pid_alive(0));
        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(u32::MAX / 2));
    }
}
