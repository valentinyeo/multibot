use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, TryLockError},
};

pub const MAX_REPORT_BYTES: usize = 64 * 1024;
static BREADCRUMBS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CrashReport {
    pub report_id: String,
    pub timestamp_ms: i64,
    pub app_version: String,
    pub os: String,
    pub arch: String,
    pub kind: String,
    pub thread: String,
    pub message: String,
    pub location: Option<String>,
    pub exception_code: Option<String>,
    pub backtrace: String,
    pub breadcrumbs: Vec<String>,
}

pub fn record_breadcrumb(tag: &str) {
    let tag = tag.chars().filter(|c| !c.is_control()).take(96).collect();
    let mut ring = BREADCRUMBS.lock().unwrap_or_else(|e| e.into_inner());
    if ring.len() == 32 {
        ring.pop_front();
    }
    ring.push_back(tag);
}

pub fn recent_breadcrumbs() -> Vec<String> {
    // A panic can happen while the recording thread holds the lock.
    let ring = match BREADCRUMBS.try_lock() {
        Ok(ring) => ring,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return Vec::new(),
    };
    ring.iter().cloned().collect()
}

pub fn sanitize_report_id(raw: &str) -> Option<String> {
    (!raw.is_empty()
        && raw.len() <= 96
        && !raw.contains("..")
        && raw != "."
        && raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)))
    .then(|| raw.to_owned())
}

fn cap_bytes(text: &mut String, max: usize) {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn report_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort_by_key(|p| (p.metadata().and_then(|m| m.modified()).ok(), p.clone()));
    files
}

fn prune(dir: &Path, limit: usize) {
    let files = report_files(dir);
    for file in files.iter().take(files.len().saturating_sub(limit)) {
        let _ = fs::remove_file(file);
    }
}

pub fn write_crash_report(dir: &Path, report: &CrashReport) -> io::Result<PathBuf> {
    let id = sanitize_report_id(&report.report_id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid crash report id"))?;
    let mut report = report.clone();
    cap_bytes(&mut report.message, 4 * 1024);
    cap_bytes(&mut report.backtrace, 24 * 1024);
    report.breadcrumbs = report
        .breadcrumbs
        .iter()
        .rev()
        .take(32)
        .rev()
        .map(|s| s.chars().filter(|c| !c.is_control()).take(96).collect())
        .collect();
    let payload = serde_json::to_vec(&report)?;
    if payload.len() > MAX_REPORT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "crash report too large",
        ));
    }
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{id}.json"));
    let temp = dir.join(format!("{id}.tmp"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temp)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    prune(dir, 20);
    Ok(path)
}

pub fn load_unsent_reports(dir: &Path) -> Vec<(PathBuf, CrashReport)> {
    report_files(dir)
        .into_iter()
        .filter_map(|path| {
            let file = fs::File::open(&path).ok()?;
            if file.metadata().ok()?.len() > MAX_REPORT_BYTES as u64 {
                return None;
            }
            let mut bytes = Vec::new();
            file.take(MAX_REPORT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() > MAX_REPORT_BYTES {
                return None;
            }
            let report: CrashReport = serde_json::from_slice(&bytes).ok()?;
            let id = sanitize_report_id(&report.report_id)?;
            if path.file_stem()?.to_str()? != id {
                return None;
            }
            Some((path, report))
        })
        .take(10)
        .collect()
}

pub fn mark_report_sent(dir: &Path, report_id: &str) {
    let Some(id) = sanitize_report_id(report_id) else {
        return;
    };
    let path = dir.join(format!("{id}.json"));
    let sent = dir.join("sent");
    if fs::create_dir_all(&sent)
        .and_then(|()| fs::rename(&path, sent.join(format!("{id}.json"))))
        .is_err()
    {
        let _ = fs::remove_file(path);
    }
    prune(&sent, 20);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(id: &str) -> CrashReport {
        CrashReport {
            report_id: id.into(),
            timestamp_ms: 1,
            app_version: "test".into(),
            os: "test".into(),
            arch: "test".into(),
            kind: "panic".into(),
            thread: "main".into(),
            message: "é".repeat(5000),
            location: None,
            exception_code: None,
            backtrace: "x".repeat(30 * 1024),
            breadcrumbs: vec![],
        }
    }

    #[test]
    fn breadcrumb_bounds_order_and_controls() {
        for i in 0..40 {
            record_breadcrumb(&format!("action:{i}\n\r\t"));
        }
        let recent = recent_breadcrumbs();
        assert_eq!(recent.len(), 32);
        assert_eq!(recent.first().unwrap(), "action:8");
        assert_eq!(recent.last().unwrap(), "action:39");
        record_breadcrumb(&"é".repeat(200));
        assert_eq!(recent_breadcrumbs().last().unwrap().chars().count(), 96);
        let _guard = BREADCRUMBS.lock().unwrap_or_else(|e| e.into_inner());
        assert!(recent_breadcrumbs().is_empty());
        drop(_guard);
        let _ = std::thread::spawn(|| {
            let _guard = BREADCRUMBS.lock().unwrap_or_else(|e| e.into_inner());
            panic!("poison breadcrumb lock");
        })
        .join();
        record_breadcrumb("action:after-poison");
        assert_eq!(recent_breadcrumbs().last().unwrap(), "action:after-poison");
    }

    #[test]
    fn rejects_unsafe_ids() {
        for id in [
            "",
            ".",
            "..",
            "../escape",
            "a..b",
            "a/b",
            "a\\b",
            "a\n",
            "é",
        ] {
            assert_eq!(sanitize_report_id(id), None, "{id:?}");
        }
        assert!(sanitize_report_id(&"a".repeat(97)).is_none());
        assert_eq!(
            sanitize_report_id("crash-123_4.5"),
            Some("crash-123_4.5".into())
        );
    }

    #[test]
    fn store_lifecycle_bounds_and_malformed_files() {
        let dir = std::env::temp_dir().join(format!(
            "multibot-crash-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for i in 0..25 {
            write_crash_report(&dir, &report(&format!("crash-{i:03}"))).unwrap();
        }
        assert_eq!(report_files(&dir).len(), 20);
        assert!(!dir.join("crash-000.json").exists());
        let loaded = load_unsent_reports(&dir);
        assert_eq!(loaded.len(), 10);
        assert_eq!(loaded[0].1.message.len(), 4096);
        assert_eq!(loaded[0].1.backtrace.len(), 24 * 1024);
        for (_, r) in loaded {
            mark_report_sent(&dir, &r.report_id);
        }
        assert_eq!(report_files(&dir).len(), 10);
        assert_eq!(report_files(&dir.join("sent")).len(), 10);
        fs::write(dir.join("bad.json"), b"not json").unwrap();
        fs::write(dir.join("huge.json"), vec![b' '; MAX_REPORT_BYTES + 1]).unwrap();
        assert_eq!(load_unsent_reports(&dir).len(), 10);
        assert!(write_crash_report(&dir, &report("../escape")).is_err());
        mark_report_sent(&dir, "../escape");
        for i in 25..50 {
            let r = report(&format!("crash-{i:03}"));
            write_crash_report(&dir, &r).unwrap();
            mark_report_sent(&dir, &r.report_id);
        }
        assert_eq!(report_files(&dir.join("sent")).len(), 20);
        fs::remove_dir_all(dir).unwrap();
    }
}
