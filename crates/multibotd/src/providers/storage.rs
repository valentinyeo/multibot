use super::*;
use anyhow::Context;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMetaEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// Newest message a person typed into this chat through the daemon, across every
    /// device. Automated cross-session and cron prompts never set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_human_input_ms: Option<i64>,
    /// The model and effort the user last picked for this chat, so a fresh daemon, a reply
    /// from another device, or an app restart keeps running the chosen model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortLevel>,
    #[serde(default)]
    pub updated_at_ms: i64,
}

pub(crate) fn session_metadata_priority(id: &str, meta: &SessionMetaEntry) -> u8 {
    u8::from(
        meta.native_session_id
            .as_deref()
            .is_some_and(|native| native != id),
    ) * 4
        + u8::from(
            meta.title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty()),
        ) * 2
        + u8::from(meta.workspace.is_some())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetadataStore {
    #[serde(default)]
    pub sessions: HashMap<String, SessionMetaEntry>,
}

impl MetadataStore {
    pub fn path(home: &Path) -> PathBuf {
        home.join(".multibot").join("metadata.json")
    }

    pub fn load(home: &Path) -> Self {
        Self::load_strict(home).unwrap_or_else(|err| {
            eprintln!("{err:#}");
            Self::default()
        })
    }

    fn load_strict(home: &Path) -> Result<Self> {
        let path = Self::path(home);
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
        };
        serde_json::from_slice(&raw).with_context(|| format!("parse {}", path.display()))
    }

    pub fn update<R>(home: &Path, f: impl FnOnce(&mut Self) -> R) -> Result<R> {
        let path = Self::path(home);
        with_file_lock(&path, || {
            let mut store = Self::load_strict(home)?;
            let result = f(&mut store);
            write_json_atomic(&path, &store)?;
            Ok(result)
        })
    }

    #[cfg(test)]
    pub fn save(&self, home: &Path) -> Result<()> {
        write_json_atomic(&Self::path(home), self)
    }

    pub fn get(&self, session_id: &str) -> Option<&SessionMetaEntry> {
        self.sessions.get(session_id)
    }

    /// Records a human prompt monotonically, so a late or out-of-order write can never
    /// move the timestamp backwards.
    pub fn record_human_input(&mut self, session_id: &str, ts_ms: i64) {
        let entry = self.sessions.entry(session_id.to_string()).or_default();
        entry.last_human_input_ms = Some(entry.last_human_input_ms.unwrap_or(i64::MIN).max(ts_ms));
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArchivedEntry {
    #[serde(default)]
    pub kill_process: bool,
    pub archived_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArchiveStore {
    #[serde(default)]
    pub archived: HashMap<String, ArchivedEntry>,
}

impl ArchiveStore {
    pub fn path(home: &Path) -> PathBuf {
        home.join(".multibot").join("archive.json")
    }

    pub fn load(home: &Path) -> Self {
        Self::load_strict(home).unwrap_or_else(|err| {
            eprintln!("{err:#}");
            Self::default()
        })
    }

    fn load_strict(home: &Path) -> Result<Self> {
        let path = Self::path(home);
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
        };
        serde_json::from_slice(&raw).with_context(|| format!("parse {}", path.display()))
    }

    pub fn update<R>(home: &Path, f: impl FnOnce(&mut Self) -> R) -> Result<R> {
        let path = Self::path(home);
        with_file_lock(&path, || {
            let mut store = Self::load_strict(home)?;
            let result = f(&mut store);
            write_json_atomic(&path, &store)?;
            Ok(result)
        })
    }

    #[cfg(test)]
    pub fn save(&self, home: &Path) -> Result<()> {
        write_json_atomic(&Self::path(home), self)
    }

    pub fn is_archived(&self, session_id: &str) -> bool {
        self.archived.contains_key(session_id)
    }
}

pub(crate) fn with_file_lock<R>(path: &Path, f: impl FnOnce() -> Result<R>) -> Result<R> {
    let parent = path.parent().expect("store parent");
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(path.with_extension("json.lock"))?;
    lock.lock()?;
    f()
}

/// Context passed into discovery/summarization to combine transcript state with daemon state.
///
/// `server_workspaces` carries the workspace the legacy `multiprompt` server recorded for a
/// chat, so a live session can be surfaced with the workspace it belongs to instead of
/// landing in the desktop's catch-all bucket.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let data = serde_json::to_vec_pretty(value)?;
    write_bytes_atomic(path, &data)
}

/// Writes `body` beside `path` and renames it into place, so a reader never sees a half file.
pub fn write_text_atomic(path: &Path, body: &str) -> Result<()> {
    write_bytes_atomic(path, body.as_bytes())
}

fn write_bytes_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let counter = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        "{}.tmp.{}.{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("state"),
        std::process::id(),
        counter
    );
    let tmp_path = path.with_file_name(tmp_name);

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let write_res = (|| -> Result<()> {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_text_atomic_replaces_body_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!(
            "multibot-storage-text-{}-{}",
            std::process::id(),
            ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("conv.pbtxt");
        write_text_atomic(&path, "title:\"One\"\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "title:\"One\"\n");
        write_text_atomic(&path, "plan_execute:true title:\"Two\"").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "plan_execute:true title:\"Two\""
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn storage_updates_fail_closed_and_initialize_missing_files() {
        let home =
            std::env::temp_dir().join(format!("multibot-storage-strict-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        MetadataStore::update(&home, |s| {
            s.sessions
                .insert("kept".into(), SessionMetaEntry::default());
        })
        .unwrap();
        ArchiveStore::update(&home, |s| {
            s.archived.insert("kept".into(), ArchivedEntry::default());
        })
        .unwrap();
        assert!(MetadataStore::load(&home).get("kept").is_some());
        assert!(ArchiveStore::load(&home).is_archived("kept"));
        let corrupt = b"{corrupt JSON\xff";
        for path in [MetadataStore::path(&home), ArchiveStore::path(&home)] {
            fs::write(&path, corrupt).unwrap();
        }
        assert!(MetadataStore::update(&home, |_| panic!("must not mutate")).is_err());
        assert!(ArchiveStore::update(&home, |_| panic!("must not mutate")).is_err());
        for path in [MetadataStore::path(&home), ArchiveStore::path(&home)] {
            assert_eq!(fs::read(&path).unwrap(), corrupt);
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
        }
        assert!(MetadataStore::update(&home, |_| ()).is_err());
        assert!(ArchiveStore::update(&home, |_| ()).is_err());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn concurrent_metadata_and_archive_updates_preserve_all_keys() {
        let home =
            std::env::temp_dir().join(format!("multibot-locked-storage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|worker| {
                let home = home.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    for index in 0..20 {
                        let key = format!("{worker}-{index}");
                        MetadataStore::update(&home, |store| {
                            store.sessions.insert(
                                key.clone(),
                                SessionMetaEntry {
                                    title: Some(key.clone()),
                                    ..Default::default()
                                },
                            );
                        })
                        .unwrap();
                        ArchiveStore::update(&home, |store| {
                            store.archived.insert(
                                key,
                                ArchivedEntry {
                                    archived_at_ms: index,
                                    ..Default::default()
                                },
                            );
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let metadata = MetadataStore::load(&home);
        let archive = ArchiveStore::load(&home);
        assert_eq!(metadata.sessions.len(), 160);
        assert_eq!(archive.archived.len(), 160);
        for key in metadata.sessions.keys() {
            assert!(archive.archived.contains_key(key));
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn human_input_timestamp_is_monotonic_and_survives_reload() {
        let home = std::env::temp_dir().join(format!(
            "multibot-human-input-{}-{}",
            std::process::id(),
            ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&home);
        MetadataStore::update(&home, |store| {
            store.record_human_input("chat", 500);
            store.record_human_input("chat", 900);
            // A late write that lands out of order must never move the clock backwards.
            store.record_human_input("chat", 700);
        })
        .unwrap();
        let loaded = MetadataStore::load(&home);
        assert_eq!(
            loaded.get("chat").unwrap().last_human_input_ms,
            Some(900)
        );
        // The rest of the entry keeps its defaults, so a human prompt never invents a title.
        assert_eq!(loaded.get("chat").unwrap().title, None);
        assert_eq!(loaded.get("chat").unwrap().updated_at_ms, 0);
        fs::remove_dir_all(home).unwrap();
    }
}
