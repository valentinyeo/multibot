use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: usize = 128;
// Entry count alone would allow over 10 MiB of base64, exceeding the daemon's RAM budget.
const CACHE_BYTES: usize = 512 * 1024;
const TTL: Duration = Duration::from_secs(5 * 60);
const CANDIDATES: &[&str] = &[
    "favicon.svg",
    "favicon.png",
    "favicon.ico",
    "public/favicon.svg",
    "public/favicon.png",
    "public/favicon.ico",
    "app/icon.svg",
    "app/icon.png",
    "app/favicon.ico",
    "src/app/icon.svg",
    "src/app/icon.png",
    "assets/icon.svg",
    "assets/icon.png",
];

#[derive(Debug)]
pub struct RepoFavicon {
    pub sha256: String,
    pub ext: String,
    pub data_base64: String,
}

struct Entry {
    home: PathBuf,
    cwd: String,
    loaded: Instant,
    favicon: Option<Arc<RepoFavicon>>,
}

#[derive(Default)]
struct Resolver {
    entries: VecDeque<Entry>,
}

impl Resolver {
    fn resolve(&mut self, home: &Path, cwd: &str) -> Option<Arc<RepoFavicon>> {
        let now = Instant::now();
        self.entries
            .retain(|entry| now.duration_since(entry.loaded) < TTL);
        if let Some(entry) = self.entries.iter().find(|e| e.home == home && e.cwd == cwd) {
            return entry.favicon.clone();
        }
        let favicon = resolve_uncached(home, Path::new(cwd)).map(Arc::new);
        self.entries.push_back(Entry {
            home: home.to_path_buf(),
            cwd: cwd.to_string(),
            loaded: now,
            favicon: favicon.clone(),
        });
        while self.entries.len() > MAX_ENTRIES
            || self
                .entries
                .iter()
                .map(|entry| {
                    entry.cwd.len()
                        + entry.home.as_os_str().len()
                        + entry
                            .favicon
                            .as_ref()
                            .map_or(0, |f| f.data_base64.len() + f.sha256.len() + f.ext.len())
                })
                .sum::<usize>()
                > CACHE_BYTES
        {
            self.entries.pop_front();
        }
        favicon
    }
}

pub fn resolve(home: &Path, cwd: &str) -> Option<Arc<RepoFavicon>> {
    static CACHE: OnceLock<Mutex<Resolver>> = OnceLock::new();
    CACHE
        .get_or_init(Default::default)
        .lock()
        .ok()?
        .resolve(home, cwd)
}

pub(crate) fn populate(home: &Path, sessions: &mut [multibot_proto::SessionSummary]) {
    for session in sessions {
        session.repo_favicon_hash = session
            .cwd
            .as_deref()
            .and_then(|cwd| resolve(home, cwd))
            .map(|favicon| favicon.sha256.clone());
    }
}

fn repo_root(home: &Path, cwd: &Path) -> Option<PathBuf> {
    if !cwd.is_absolute() {
        return None;
    }
    let cwd = fs::canonicalize(cwd).ok()?;
    if !cwd.is_dir() {
        return None;
    }
    let home = fs::canonicalize(home).ok()?;
    let boundary = if cwd.starts_with(&home) {
        home.as_path()
    } else {
        Path::new("/")
    };
    let mut root = cwd.as_path();
    for depth in 0..=3 {
        if root.join(".git").exists() {
            return Some(root.to_path_buf());
        }
        if root == boundary || depth == 3 {
            break;
        }
        let Some(parent) = root.parent() else {
            break;
        };
        root = parent;
    }
    Some(cwd)
}

// Open relative to directory handles without following symlinks. This also prevents
// a concurrent symlink swap from turning a favicon request into an arbitrary file read.
#[cfg(unix)]
fn open_candidate(root: &Path, relative: &str) -> std::io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let mut directory = File::open("/")?;
    let path = root.join(relative);
    let mut parts = path
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name),
            _ => None,
        })
        .peekable();
    while let Some(part) = parts.next() {
        let name = std::ffi::CString::new(part.as_bytes())?;
        let last = parts.peek().is_none();
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | if last {
                libc::O_NONBLOCK
            } else {
                libc::O_DIRECTORY
            };
        let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if last {
            return Ok(file);
        }
        directory = file;
    }
    unreachable!()
}

#[cfg(not(unix))]
fn open_candidate(root: &Path, relative: &str) -> std::io::Result<File> {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
        if fs::symlink_metadata(&path)?.file_type().is_symlink() {
            return Err(std::io::Error::other("symlink favicon"));
        }
    }
    File::open(path)
}

fn resolve_uncached(home: &Path, cwd: &Path) -> Option<RepoFavicon> {
    let root = repo_root(home, cwd)?;
    for relative in CANDIDATES {
        let Ok(file) = open_candidate(&root, relative) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
            continue;
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize + 1);
        if file
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.is_empty()
            || bytes.len() > MAX_BYTES
        {
            continue;
        }
        return Some(RepoFavicon {
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            ext: Path::new(relative).extension()?.to_str()?.to_string(),
            data_base64: STANDARD.encode(&bytes),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "multibot-favicon-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn resolve(&self, cwd: &Path) -> Option<RepoFavicon> {
            resolve_uncached(&self.0, cwd)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn svg_png_ico_and_priority() {
        let f = Fixture::new();
        for (name, bytes, ext) in [
            ("favicon.ico", &b"\0\0\x01\0"[..], "ico"),
            ("favicon.png", &b"\x89PNG\r\n\x1a\n"[..], "png"),
            ("favicon.svg", &b"<svg/>"[..], "svg"),
        ] {
            fs::write(f.0.join(name), bytes).unwrap();
            let icon = f.resolve(&f.0).unwrap();
            assert_eq!(icon.ext, ext);
            assert_eq!(STANDARD.decode(icon.data_base64).unwrap(), bytes);
            assert_eq!(icon.sha256, format!("{:x}", Sha256::digest(bytes)));
        }
    }

    #[test]
    fn finds_every_candidate_in_declared_priority_order() {
        for relative in CANDIDATES {
            let f = Fixture::new();
            let path = f.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"icon bytes").unwrap();
            let icon = f.resolve(&f.0).unwrap();
            assert_eq!(icon.ext, path.extension().unwrap().to_str().unwrap());
            assert_eq!(STANDARD.decode(icon.data_base64).unwrap(), b"icon bytes");
        }
        let f = Fixture::new();
        for (n, relative) in CANDIDATES.iter().enumerate().rev() {
            let path = f.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, n.to_string()).unwrap();
            assert_eq!(
                STANDARD
                    .decode(f.resolve(&f.0).unwrap().data_base64)
                    .unwrap(),
                n.to_string().as_bytes()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_regular_files_never_block_resolution() {
        use std::os::unix::ffi::OsStrExt;
        let f = Fixture::new();
        let fifo = std::ffi::CString::new(f.0.join("favicon.svg").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        fs::write(f.0.join("favicon.png"), b"PNG").unwrap();
        assert_eq!(f.resolve(&f.0).unwrap().ext, "png");
    }

    #[test]
    fn parent_git_root_and_depth_boundary() {
        let f = Fixture::new();
        fs::create_dir(f.0.join(".git")).unwrap();
        fs::create_dir_all(f.0.join("a/b/c/d")).unwrap();
        fs::create_dir(f.0.join("public")).unwrap();
        fs::write(f.0.join("public/favicon.svg"), "<svg/>").unwrap();
        assert!(f.resolve(&f.0.join("a/b/c")).is_some());
        assert!(f.resolve(&f.0.join("a/b/c/d")).is_none());
    }

    #[test]
    fn never_ascends_above_home_and_without_git_uses_cwd() {
        let f = Fixture::new();
        fs::create_dir_all(f.0.join("home/child")).unwrap();
        fs::create_dir(f.0.join(".git")).unwrap();
        fs::write(f.0.join("favicon.svg"), "<svg/>").unwrap();
        assert!(resolve_uncached(&f.0.join("home"), &f.0.join("home/child")).is_none());
        fs::remove_dir(f.0.join(".git")).unwrap();
        assert!(f.resolve(&f.0.join("home/child")).is_none());
        assert!(f.resolve(Path::new("relative")).is_none());
    }

    #[test]
    fn bounded_read_skips_oversized_unreadable_and_empty_candidates() {
        let f = Fixture::new();
        fs::write(f.0.join("favicon.svg"), vec![b'a'; MAX_BYTES + 1]).unwrap();
        fs::create_dir(f.0.join("favicon.png")).unwrap();
        fs::write(f.0.join("favicon.ico"), vec![b'b'; MAX_BYTES]).unwrap();
        let icon = f.resolve(&f.0).unwrap();
        assert_eq!(icon.ext, "ico");
        assert_eq!(STANDARD.decode(icon.data_base64).unwrap().len(), MAX_BYTES);
        fs::write(f.0.join("favicon.svg"), []).unwrap();
        assert_eq!(f.resolve(&f.0).unwrap().ext, "ico");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_file_and_directory_symlink_escapes() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let outside = Fixture::new();
        fs::write(outside.0.join("favicon.svg"), "<svg/>").unwrap();
        symlink(outside.0.join("favicon.svg"), f.0.join("favicon.svg")).unwrap();
        symlink(&outside.0, f.0.join("public")).unwrap();
        assert!(f.resolve(&f.0).is_none());
        fs::write(f.0.join("favicon.png"), b"PNG").unwrap();
        assert_eq!(f.resolve(&f.0).unwrap().ext, "png");
    }

    #[test]
    fn positive_negative_cache_and_expiry() {
        let f = Fixture::new();
        let cwd = f.0.to_str().unwrap();
        let mut resolver = Resolver::default();
        assert!(resolver.resolve(&f.0, cwd).is_none());
        fs::write(f.0.join("favicon.svg"), "<svg/>").unwrap();
        assert!(resolver.resolve(&f.0, cwd).is_none());
        resolver.entries.front_mut().unwrap().loaded -= TTL;
        let first = resolver.resolve(&f.0, cwd).unwrap();
        fs::remove_file(f.0.join("favicon.svg")).unwrap();
        assert!(Arc::ptr_eq(&first, &resolver.resolve(&f.0, cwd).unwrap()));
        resolver.entries.front_mut().unwrap().loaded -= TTL;
        assert!(resolver.resolve(&f.0, cwd).is_none());
    }

    #[test]
    fn cache_entry_and_byte_limits() {
        let f = Fixture::new();
        let mut resolver = Resolver::default();
        for n in 0..MAX_ENTRIES + 1 {
            resolver.resolve(&f.0, &format!("/missing/{n}"));
        }
        assert_eq!(resolver.entries.len(), MAX_ENTRIES);
        assert!(resolver.entries.iter().all(|e| e.cwd != "/missing/0"));
        for n in 0..10 {
            let dir = f.0.join(n.to_string());
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("favicon.svg"), vec![b'a'; MAX_BYTES]).unwrap();
            resolver.resolve(&f.0, dir.to_str().unwrap());
        }
        assert!(
            resolver
                .entries
                .iter()
                .filter(|e| e.favicon.is_some())
                .count()
                < 7
        );
    }
}
