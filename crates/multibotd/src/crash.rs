use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub(crate) fn record(home: &Path, report_id: &str, payload: &str) -> io::Result<()> {
    if report_id.is_empty()
        || report_id.len() > 96
        || report_id == "."
        || report_id.contains("..")
        || !report_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        || payload.len() > 64 * 1024
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid crash report",
        ));
    }
    // Validate without materializing the report or retaining any chat-related data.
    serde_json::from_str::<serde::de::IgnoredAny>(payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let dir = home.join(".multibot/crashes");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{report_id}.json"));
    // Retries after a lost acknowledgement must not replace a previously recorded report.
    if path.symlink_metadata().is_ok() {
        return if path.symlink_metadata()?.file_type().is_file() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular crash file",
            ))
        };
    }
    let temp = dir.join(format!("{report_id}.tmp"));
    // The single disk worker owns this temporary file, including leftovers from a crash.
    let _ = fs::remove_file(&temp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temp)?;
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result?;
    let mut files: Vec<_> = fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort_by_key(|p| (p.metadata().and_then(|m| m.modified()).ok(), p.clone()));
    for path in files.iter().take(files.len().saturating_sub(50)) {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_stores_prunes_and_retries() {
        let home = std::env::temp_dir().join(format!(
            "multibotd-crash-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for id in ["", ".", "..", "../escape", "a/b", "a\\b", "a..b", "a\n"] {
            assert!(record(&home, id, "{}").is_err());
        }
        assert!(record(&home, &"a".repeat(97), "{}").is_err());
        assert!(record(&home, "oversized", &" ".repeat(65537)).is_err());
        assert!(record(&home, "malformed", "not json").is_err());
        record(&home, "crash-000", "{\"kind\":\"panic\"}").unwrap();
        record(&home, "crash-000", "{}").unwrap();
        let dir = home.join(".multibot/crashes");
        assert_eq!(
            fs::read_to_string(dir.join("crash-000.json")).unwrap(),
            "{\"kind\":\"panic\"}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.join("crash-000.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        for i in 1..55 {
            record(&home, &format!("crash-{i:03}"), "{}").unwrap();
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 50);
        assert!(!dir.join("crash-000.json").exists());
        assert!(!home.join("ZigShell").exists());
        fs::remove_dir_all(home).unwrap();
    }
}
