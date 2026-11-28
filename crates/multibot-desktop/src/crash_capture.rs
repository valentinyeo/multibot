use multibot_core::{
    MultibotSettings,
    crash::{self, CrashReport},
};
use multibot_proto::ClientRequest;
use std::{
    collections::HashSet,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::mpsc::UnboundedSender;

static CAPTURING: AtomicBool = AtomicBool::new(false);
static UPLOAD: Mutex<Option<(String, HashSet<String>)>> = Mutex::new(None);

fn report(
    kind: &str,
    message: String,
    location: Option<String>,
    exception_code: Option<String>,
    backtrace: String,
) {
    // Neither a recursive panic nor a second crashing thread may reenter the writer.
    if CAPTURING.swap(true, Ordering::SeqCst) {
        return;
    }
    let timestamp_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    let report = CrashReport {
        report_id: format!("crash-{timestamp_ms}-{}", std::process::id()),
        timestamp_ms,
        app_version: multibot_proto::build_version().into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        kind: kind.into(),
        thread: std::thread::current().name().unwrap_or("unnamed").into(),
        message,
        location,
        exception_code,
        backtrace,
        breadcrumbs: crash::recent_breadcrumbs(),
    };
    let _ = crash::write_crash_report(&MultibotSettings::config_dir().join("crashes"), &report);
    CAPTURING.store(false, Ordering::SeqCst);
}

pub(crate) fn install_crash_handlers() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| info.payload().downcast_ref::<&str>().map(|s| (*s).into()))
            .unwrap_or_else(|| "non-string panic payload".into());
        report(
            "panic",
            message,
            info.location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
            None,
            std::backtrace::Backtrace::force_capture().to_string(),
        );
        previous(info);
    }));
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter(Some(
            windows_exception,
        ));
    }
}

#[cfg(windows)]
unsafe extern "system" fn windows_exception(
    info: *const windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::System::{
        Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH, LibraryLoader::GetModuleHandleW,
    };
    if !info.is_null() && !unsafe { (*info).ExceptionRecord }.is_null() {
        let exception = unsafe { &*(*info).ExceptionRecord };
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let address = exception.ExceptionAddress as usize;
        report(
            "windows_exception",
            format!("Unhandled exception at 0x{address:016X}"),
            None,
            Some(format!("0x{:08X}", exception.ExceptionCode as u32)),
            format!(
                "ExceptionAddress=0x{address:016X}\nmultibot.exe base=0x{base:016X}\n{}",
                std::backtrace::Backtrace::force_capture()
            ),
        );
    }
    EXCEPTION_CONTINUE_SEARCH
}

pub(crate) fn upload_pending(host: &str, tx: &UnboundedSender<ClientRequest>) {
    let mut upload = UPLOAD.lock().unwrap_or_else(|e| e.into_inner());
    if upload.is_some() {
        return;
    }
    let mut ids = HashSet::new();
    for (_, report) in crash::load_unsent_reports(&MultibotSettings::config_dir().join("crashes")) {
        if let Ok(payload_json) = serde_json::to_string(&report)
            && tx
                .send(ClientRequest::ReportCrash {
                    report_id: report.report_id.clone(),
                    payload_json,
                })
                .is_ok()
        {
            ids.insert(report.report_id);
        }
    }
    if !ids.is_empty() {
        *upload = Some((host.into(), ids));
    }
}

pub(crate) fn recorded(host: &str, id: &str) {
    let mut upload = UPLOAD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((owner, ids)) = upload.as_mut()
        && owner == host
        && ids.remove(id)
    {
        crash::mark_report_sent(&MultibotSettings::config_dir().join("crashes"), id);
        if ids.is_empty() {
            *upload = None;
        }
    }
}

pub(crate) fn disconnected(host: &str) {
    let mut upload = UPLOAD.lock().unwrap_or_else(|e| e.into_inner());
    if upload.as_ref().is_some_and(|(owner, _)| owner == host) {
        *upload = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_child() {
        if std::env::var_os("MULTIBOT_CRASH_TEST_CHILD").is_none() {
            return;
        }
        install_crash_handlers();
        crash::record_breadcrumb("action:ToggleBrowserPane");
        panic!("crash capture test");
    }

    #[test]
    fn sync_child() {
        if std::env::var_os("MULTIBOT_CRASH_TEST_CHILD").is_none() {
            return;
        }
        install_crash_handlers();
        let _ = std::panic::catch_unwind(|| panic!("upload fixture"));
        let dir = MultibotSettings::config_dir().join("crashes");
        let id = crash::load_unsent_reports(&dir)[0].1.report_id.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (other_tx, mut other_rx) = tokio::sync::mpsc::unbounded_channel();
        upload_pending("first", &tx);
        upload_pending("second", &other_tx);
        assert!(other_rx.try_recv().is_err());
        let ClientRequest::ReportCrash {
            report_id,
            payload_json,
        } = rx.try_recv().unwrap()
        else {
            panic!("expected crash upload");
        };
        assert_eq!(report_id, id);
        assert_eq!(
            serde_json::from_str::<CrashReport>(&payload_json)
                .unwrap()
                .message,
            "upload fixture"
        );
        recorded("second", &id);
        assert_eq!(crash::load_unsent_reports(&dir).len(), 1);
        disconnected("second");
        upload_pending("second", &other_tx);
        assert!(other_rx.try_recv().is_err());
        disconnected("first");
        upload_pending("second", &other_tx);
        assert!(other_rx.try_recv().is_ok());
        recorded("second", "../escape");
        assert_eq!(crash::load_unsent_reports(&dir).len(), 1);
        recorded("second", &id);
        assert!(crash::load_unsent_reports(&dir).is_empty());
        assert!(dir.join("sent").join(format!("{id}.json")).exists());
        upload_pending("first", &tx);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn sync_waits_for_ack_and_retries_after_disconnect() {
        let root =
            std::env::temp_dir().join(format!("multibot-crash-sync-test-{}", std::process::id()));
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_capture::tests::sync_child", "--nocapture"])
            .env("MULTIBOT_CRASH_TEST_CHILD", "1")
            .env("XDG_CONFIG_HOME", &root)
            .env("MULTIBOT_DATA_DIR", root.join("Multibot"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn panic_hook_persists_report_before_previous_hook() {
        let root = std::env::temp_dir().join(format!("multibot-panic-test-{}", std::process::id()));
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_capture::tests::panic_child",
                "--nocapture",
            ])
            .env("MULTIBOT_CRASH_TEST_CHILD", "1")
            .env("XDG_CONFIG_HOME", &root)
            .env("MULTIBOT_DATA_DIR", root.join("Multibot"))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("crash capture test"));
        let dir = root
            .join(if cfg!(windows) {
                "Multibot"
            } else {
                "multibot"
            })
            .join("crashes");
        let reports = crash::load_unsent_reports(&dir);
        assert_eq!(reports.len(), 1);
        let report = &reports[0].1;
        assert_eq!(report.kind, "panic");
        assert_eq!(report.message, "crash capture test");
        assert!(
            report
                .location
                .as_ref()
                .unwrap()
                .contains("crash_capture.rs:")
        );
        assert!(!report.backtrace.is_empty());
        assert_eq!(report.breadcrumbs, vec!["action:ToggleBrowserPane"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
