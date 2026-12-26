use multibot_proto::GitHubRepoSummary;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A repository's `.git/config` is tiny; anything larger is not a file we parse.
const MAX_GIT_CONFIG_BYTES: u64 = 64 * 1024;
const GITHUB_REPOS_CACHE_FILE: &str = "github-repos-cache.json";
const GITHUB_REPOS_CACHE_MAX_BYTES: u64 = 512 * 1024;
const GITHUB_REPOS_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const GITHUB_REPOS_LIMIT: usize = 100;
const GITHUB_REPO_DESCRIPTION_MAX_CHARS: usize = 160;
const GITHUB_REPOS_OUTPUT_MAX_BYTES: usize = 2 * 1024 * 1024;
const GITHUB_REPOS_API_TIMEOUT: Duration = Duration::from_secs(10);

/// Caps both the folders returned and the visible entries inspected per listing.
const MAX_PROJECT_DIRS: usize = 500;
/// Folders under home that hold projects, in scan order. Home itself comes last so it can never
/// use up the cap first. `true` lists every child folder, `false` only git repositories.
const HOME_PROJECT_ROOTS: [(&str, bool); 10] = [
    ("projects", true),
    ("Documents/GitHub", true),
    ("GitHub", true),
    ("source/repos", true),
    ("code", false),
    ("src", false),
    ("repos", false),
    ("work", false),
    ("dev", false),
    ("", false),
];

/// The projects folder set by the desktop app through `MULTIBOT_PROJECTS_DIR`, if usable.
#[cold]
#[inline(never)]
fn configured_projects_root(home: &Path) -> Option<PathBuf> {
    parse_projects_root(&std::env::var("MULTIBOT_PROJECTS_DIR").ok()?, home)
}

/// Expands a leading `~` and rejects anything that is still not a full path.
#[cold]
#[inline(never)]
fn parse_projects_root(raw: &str, home: &Path) -> Option<PathBuf> {
    let raw = raw.trim();
    let path = if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home.join(rest.trim_start_matches(['/', '\\']))
    } else {
        PathBuf::from(raw)
    };
    // Rebuilding from components gives Windows paths one separator style.
    path.is_absolute().then(|| path.components().collect())
}

/// Where new and cloned projects land: the configured folder, else `~/projects`.
#[cold]
#[inline(never)]
fn default_projects_root(home: &Path) -> PathBuf {
    configured_projects_root(home).unwrap_or_else(|| home.join("projects"))
}

#[cold]
#[inline(never)]
pub(crate) fn list_project_dirs(home: &Path) -> Vec<String> {
    list_project_dirs_from(home, configured_projects_root(home).as_deref())
}

#[cold]
#[inline(never)]
fn list_project_dirs_from(home: &Path, configured: Option<&Path>) -> Vec<String> {
    let configured = configured.filter(|root| root.is_dir());
    let configured_real = configured.and_then(|root| root.canonicalize().ok());
    let mut directories = BTreeSet::new();
    let mut remaining = MAX_PROJECT_DIRS;
    if let Some(root) = configured {
        directories.insert(root.to_string_lossy().into_owned());
        remaining -= 1;
        scan_project_root(root, true, &mut remaining, &mut directories);
    }
    for (name, any_folder) in HOME_PROJECT_ROOTS {
        if remaining == 0 {
            break;
        }
        let root = name
            .split('/')
            .fold(home.to_path_buf(), |path, part| path.join(part));
        // The configured folder was already scanned, possibly spelled in another letter case.
        if configured_real.is_some() && root.canonicalize().ok() == configured_real {
            continue;
        }
        if name == "projects" && root.is_dir() {
            directories.insert(root.to_string_lossy().into_owned());
            remaining -= 1;
        }
        scan_project_root(&root, any_folder, &mut remaining, &mut directories);
    }
    directories.into_iter().collect()
}

#[cold]
#[inline(never)]
fn scan_project_root(
    root: &Path,
    any_folder: bool,
    remaining: &mut usize,
    directories: &mut BTreeSet<String>,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    // Hidden folders and agent worktrees are dropped before the cap so they never crowd out repos.
    let visible = entries.flatten().filter(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        !name.starts_with('.') && !name.contains("-wt-")
    });
    for entry in visible.take(*remaining) {
        *remaining -= 1;
        // Do not traverse symlinks, including links back to a project root.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if any_folder || path.join(".git").exists() {
            directories.insert(path.to_string_lossy().into_owned());
        }
    }
}

/// What `create_or_clone_project_dir` did, so the client can confirm before it refreshes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ProjectDirOutcome {
    pub(crate) path: String,
    pub(crate) created: bool,
    pub(crate) cloned: bool,
}

/// A folder name under the projects folder. Never a path: no separators, no `..`, no leading dot.
pub(crate) fn validate_project_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Project name is required".into());
    }
    if name.len() > 128 {
        return Err("Project name must be 128 bytes or fewer".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("Project name may only use A-Z, a-z, 0-9, dots, dashes and underscores".into());
    }
    if name.starts_with('.') || name.starts_with('-') {
        return Err("Project name cannot start with a dot or a dash".into());
    }
    if name.contains("..") {
        return Err("Project name cannot contain '..'".into());
    }
    Ok(name.to_string())
}

/// Canonical clone URL plus the folder name inferred from it.
pub(crate) fn normalize_clone_url(raw: &str) -> Result<(String, String), String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("A clone URL is required".into());
    }
    if url.chars().any(char::is_control) {
        return Err("Clone URL cannot contain control characters".into());
    }
    if url.chars().any(char::is_whitespace) {
        return Err("Clone URL cannot contain spaces".into());
    }
    // A leading dash would reach git as an option, not a URL.
    if url.starts_with('-') {
        return Err("Clone URL cannot start with a dash".into());
    }
    let canonical = if url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || url.starts_with("file://")
    {
        url.to_string()
    } else if let Some(rest) = url.strip_prefix("git@") {
        let Some((host, path)) = rest.split_once(':') else {
            return Err("Clone URL is not recognised".into());
        };
        if host.is_empty() || !path.contains('/') {
            return Err("Clone URL is not recognised".into());
        }
        url.to_string()
    } else if !url.contains("://") && !url.contains(':') {
        let mut parts = url.split('/');
        let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err("Use owner/repo, a git URL or a full https URL".into());
        };
        if !is_safe_url_segment(owner) || !is_safe_url_segment(repo) {
            return Err("Use owner/repo with letters, digits, dots, dashes or underscores".into());
        }
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        format!("https://github.com/{owner}/{repo}.git")
    } else {
        return Err("Clone URL is not recognised".into());
    };
    let folder = infer_folder_name(&canonical)?;
    Ok((canonical, folder))
}

/// GitHub SSH remotes fail on hosts authed through `gh auth` HTTPS only; retry as HTTPS.
pub(crate) fn github_ssh_to_https(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?
        .trim_end_matches('/');
    let (owner, repo) = rest.split_once('/')?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if !is_safe_url_segment(owner) || !is_safe_url_segment(repo) {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}.git"))
}

/// Origin URL straight from `.git/config`, with no subprocess, so listing stays cheap.
#[cold]
#[inline(never)]
pub(crate) fn read_git_origin_url(dir: &Path) -> Option<String> {
    let config = dir.join(".git").join("config");
    let meta = std::fs::metadata(&config).ok()?;
    if !meta.is_file() || meta.len() > MAX_GIT_CONFIG_BYTES {
        return None;
    }
    let content = std::fs::read_to_string(&config).ok()?;
    let mut in_origin = false;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_origin = line
                .strip_prefix('[')
                .and_then(|section| section.strip_suffix(']'))
                .is_some_and(is_origin_section);
            continue;
        }
        if !in_origin {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("url") {
            continue;
        }
        let value = value.trim().trim_matches('"').trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

#[cold]
#[inline(never)]
pub(crate) fn list_project_dirs_with_remotes(
    home: &Path,
) -> (Vec<String>, BTreeMap<String, String>) {
    let directories = list_project_dirs(home);
    let mut git_remotes = BTreeMap::new();
    for dir in &directories {
        if let Some(url) = read_git_origin_url(Path::new(dir)) {
            git_remotes.insert(dir.clone(), url);
        }
    }
    (directories, git_remotes)
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct GitHubReposCacheFile {
    #[serde(default)]
    fetched_at_ms: i64,
    #[serde(default)]
    repos: Vec<GitHubRepoSummary>,
}

#[derive(Debug, serde::Deserialize)]
struct GitHubApiRepo {
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    pushed_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[cold]
#[inline(never)]
fn github_repos_cache_path(home: &Path) -> std::path::PathBuf {
    home.join(".multibot").join(GITHUB_REPOS_CACHE_FILE)
}

/// Reads the bounded on-disk cache. Always returns any usable repos, fresh or stale.
#[cold]
#[inline(never)]
pub(crate) fn load_cached_github_repos(home: &Path, now_ms: i64) -> (Vec<GitHubRepoSummary>, bool) {
    let Ok(file) = std::fs::File::open(github_repos_cache_path(home)) else {
        return (Vec::new(), false);
    };
    let mut raw = Vec::new();
    let mut limited = Read::take(file, GITHUB_REPOS_CACHE_MAX_BYTES + 1);
    if limited.read_to_end(&mut raw).is_err()
        || raw.len() as u64 > GITHUB_REPOS_CACHE_MAX_BYTES
    {
        return (Vec::new(), false);
    }
    let Ok(cache) = serde_json::from_slice::<GitHubReposCacheFile>(&raw) else {
        return (Vec::new(), false);
    };
    let age_ms = now_ms.saturating_sub(cache.fetched_at_ms);
    let is_fresh = cache.fetched_at_ms > 0 && (0..GITHUB_REPOS_CACHE_TTL_MS).contains(&age_ms);
    let repos = cache.repos.into_iter().take(GITHUB_REPOS_LIMIT).collect();
    (repos, is_fresh)
}

/// Writes the cache atomically so a crash never leaves a half-written JSON file.
#[cold]
#[inline(never)]
pub(crate) fn save_cached_github_repos(
    home: &Path,
    now_ms: i64,
    repos: &[GitHubRepoSummary],
) -> std::io::Result<()> {
    let dir = home.join(".multibot");
    std::fs::create_dir_all(&dir)?;
    let cache = GitHubReposCacheFile {
        fetched_at_ms: now_ms,
        repos: repos.iter().take(GITHUB_REPOS_LIMIT).cloned().collect(),
    };
    let raw = serde_json::to_vec(&cache)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    if raw.len() as u64 > GITHUB_REPOS_CACHE_MAX_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "github repo cache exceeds 512 KiB",
        ));
    }
    let tmp = dir.join(format!(
        "{GITHUB_REPOS_CACHE_FILE}.tmp-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    if let Err(error) = file.write_all(&raw).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    drop(file);
    if let Err(error) = std::fs::rename(&tmp, github_repos_cache_path(home)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

/// Parses the raw `user/repos` array. Unknown fields are ignored and malformed entries skipped.
#[cold]
#[inline(never)]
fn parse_github_repos_json(raw: &[u8]) -> Option<Vec<GitHubRepoSummary>> {
    let parsed = serde_json::from_slice::<Vec<GitHubApiRepo>>(raw).ok()?;
    let mut seen = std::collections::HashSet::new();
    let mut repos = Vec::new();
    for item in parsed {
        if repos.len() >= GITHUB_REPOS_LIMIT {
            break;
        }
        let name_with_owner = item.full_name.trim();
        let url = item.html_url.trim();
        if name_with_owner.is_empty() || url.is_empty() {
            continue;
        }
        if !seen.insert(name_with_owner.to_ascii_lowercase()) {
            continue;
        }
        let description = item
            .description
            .as_deref()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(GITHUB_REPO_DESCRIPTION_MAX_CHARS)
            .collect();
        let updated_at = [item.pushed_at.as_deref(), item.updated_at.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|value| !value.is_empty())
            .map(str::to_string);
        repos.push(GitHubRepoSummary {
            name_with_owner: name_with_owner.to_string(),
            url: url.to_string(),
            description,
            is_private: item.private,
            updated_at,
        });
    }
    Some(repos)
}

/// True when a background `gh api` refresh has any chance of succeeding on this host.
#[cold]
#[inline(never)]
pub(crate) fn has_gh_auth_config(home: &Path) -> bool {
    if std::env::var_os("MULTIBOT_DISABLE_GH_REPOS").is_some_and(|value| value == "1") {
        return false;
    }
    if ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
    {
        return true;
    }
    if home.join(".config/gh/hosts.yml").is_file() {
        return true;
    }
    #[cfg(windows)]
    if let Some(app_data) = std::env::var_os("APPDATA")
        && Path::new(&app_data).join("GitHub CLI/hosts.yml").is_file()
    {
        return true;
    }
    false
}

/// Fetches the signed-in user's repositories with the existing `gh` login, then caches them.
/// Any missing binary, logged-out state, network error or timeout returns `None` quietly.
#[cold]
#[inline(never)]
pub(crate) fn fetch_github_repos(home: &Path) -> Option<Vec<GitHubRepoSummary>> {
    if std::env::var_os("MULTIBOT_DISABLE_GH_REPOS").is_some_and(|value| value == "1") {
        return None;
    }
    let path_var = std::env::var_os("PATH");
    let gh = crate::process::resolve_binary_with_path(home, path_var.as_deref(), "gh")?;
    let raw = run_gh_repos_api(&gh)?;
    let repos = parse_github_repos_json(&raw)?;
    let _ = save_cached_github_repos(home, crate::providers::now_ms(), &repos);
    Some(repos)
}

#[cold]
#[inline(never)]
fn run_gh_repos_api(gh: &Path) -> Option<Vec<u8>> {
    let mut command = Command::new(gh);
    crate::process::platform::apply_no_window_std(&mut command);
    command
        .arg("api")
        .arg("user/repos?affiliation=owner,collaborator,organization_member&sort=updated&per_page=100")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return None;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let Ok(reader) = std::thread::Builder::new()
        .name("gh-repos-stdout".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut raw = Vec::new();
            let mut limited = Read::take(&mut stdout, GITHUB_REPOS_OUTPUT_MAX_BYTES as u64 + 1);
            let _ = limited.read_to_end(&mut raw);
            let _ = stdout_tx.send(raw);
        })
    else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let deadline = Instant::now() + GITHUB_REPOS_API_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let raw = stdout_rx.recv_timeout(Duration::from_secs(1)).ok();
    let _ = reader.join();
    let status = status?;
    let raw = raw?;
    if !status.success() || raw.len() > GITHUB_REPOS_OUTPUT_MAX_BYTES {
        return None;
    }
    Some(raw)
}

#[cold]
#[inline(never)]
pub(crate) fn create_or_clone_project_dir(
    home: &Path,
    name: &str,
    clone_url: Option<&str>,
) -> Result<ProjectDirOutcome, String> {
    create_or_clone_in(&default_projects_root(home), name, clone_url)
}

#[cold]
#[inline(never)]
fn create_or_clone_in(
    projects: &Path,
    name: &str,
    clone_url: Option<&str>,
) -> Result<ProjectDirOutcome, String> {
    let mut normalized = clone_url.map(normalize_clone_url).transpose()?;
    let name = match normalized.as_ref() {
        Some((_, inferred)) if name.trim().is_empty() => inferred.clone(),
        _ => validate_project_name(name)?,
    };
    std::fs::create_dir_all(projects)
        .map_err(|error| format!("Could not create {}: {error}", projects.display()))?;
    let target = projects.join(&name);
    let path = target.to_string_lossy().into_owned();
    let Some((url, _)) = normalized.take() else {
        if target.is_dir() {
            return Ok(ProjectDirOutcome {
                path,
                created: false,
                cloned: false,
            });
        }
        if target.exists() {
            return Err("A file already exists at that path".into());
        }
        std::fs::create_dir(&target)
            .map_err(|error| format!("Could not create {}: {error}", target.display()))?;
        return Ok(ProjectDirOutcome {
            path,
            created: true,
            cloned: false,
        });
    };

    // An empty folder is a fine clone destination; anything else would be overwritten.
    let empty_dir_was_there = target.is_dir() && !dir_is_non_empty(&target);
    if target.exists() && !empty_dir_was_there {
        return Err(format!("Folder already exists: {}", target.display()));
    }
    match run_git_clone(&url, &target) {
        Ok(()) => Ok(ProjectDirOutcome {
            path,
            created: true,
            cloned: true,
        }),
        Err(first_error) => {
            discard_partial_clone(&target, empty_dir_was_there);
            // A server authed through `gh auth` reaches HTTPS only, so retry there once.
            let Some(https_url) = github_ssh_to_https(&url) else {
                return Err(first_error);
            };
            match run_git_clone(&https_url, &target) {
                Ok(()) => Ok(ProjectDirOutcome {
                    path,
                    created: true,
                    cloned: true,
                }),
                Err(retry_error) => {
                    discard_partial_clone(&target, empty_dir_was_there);
                    Err(retry_error)
                }
            }
        }
    }
}

fn is_origin_section(section: &str) -> bool {
    let mut parts = section.split_whitespace();
    parts.next() == Some("remote")
        && parts.next().map(|name| name.trim_matches('"')) == Some("origin")
}

fn is_safe_url_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment.starts_with('.')
        && !segment.starts_with('-')
        && !segment.contains("..")
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Last path segment of a clone URL, minus a trailing `.git`.
fn infer_folder_name(url: &str) -> Result<String, String> {
    let without_trailing = url.trim_end_matches('/');
    let tail = if let Some((_, rest)) = without_trailing.split_once("://") {
        rest.split_once('/').map_or("", |(_, path)| path)
    } else if let Some((_, rest)) = without_trailing.split_once(':') {
        rest
    } else {
        without_trailing
    };
    let last = tail
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let name = last.strip_suffix(".git").unwrap_or(last);
    if name.is_empty() {
        return Err("Could not work out a folder name from the clone URL".into());
    }
    validate_project_name(name)
}

fn dir_is_non_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

fn run_git_clone(url: &str, target: &Path) -> Result<(), String> {
    let mut command = Command::new("git");
    crate::process::platform::apply_no_window_std(&mut command);
    let output = command
        .arg("clone")
        .arg("--")
        .arg(url)
        .arg(target)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("Could not run git: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(last_stderr_line(&output.stderr))
}

fn last_stderr_line(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect::<String>())
        .unwrap_or_else(|| "git clone failed".to_string())
}

fn discard_partial_clone(target: &Path, restore_empty_dir: bool) {
    if !target.exists() {
        return;
    }
    let _ = std::fs::remove_dir_all(target);
    if restore_empty_dir {
        let _ = std::fs::create_dir(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(label: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "multibot-project-dirs-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn file_url(path: &Path) -> String {
        format!(
            "file:///{}",
            path.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        )
    }

    #[test]
    fn validate_project_name_rejects_paths_and_flags() {
        for bad in [
            "",
            "   ",
            ".",
            "..",
            "../evil",
            "a/b",
            "a\\b",
            "-flag",
            ".hidden",
            "a..b",
            "caf\u{e9}",
        ] {
            assert!(
                validate_project_name(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
        for good in ["calorie-mcp", "my_app.v2", "A1"] {
            assert_eq!(validate_project_name(good).unwrap(), good);
        }
        assert_eq!(validate_project_name("  padded  ").unwrap(), "padded");
        assert!(validate_project_name("a".repeat(129).as_str()).is_err());
    }

    #[test]
    fn normalize_clone_url_accepts_github_forms_and_infers_the_folder() {
        for (raw, expected_url, expected_name) in [
            (
                "valentinyeo/calorie-mcp",
                "https://github.com/valentinyeo/calorie-mcp.git",
                "calorie-mcp",
            ),
            (
                "  https://github.com/valentinyeo/calorie-mcp  ",
                "https://github.com/valentinyeo/calorie-mcp",
                "calorie-mcp",
            ),
            (
                "https://github.com/valentinyeo/calorie-mcp/",
                "https://github.com/valentinyeo/calorie-mcp/",
                "calorie-mcp",
            ),
            (
                "git@github.com:valentinyeo/calorie-mcp.git",
                "git@github.com:valentinyeo/calorie-mcp.git",
                "calorie-mcp",
            ),
            (
                "ssh://git@github.com/valentinyeo/calorie-mcp.git",
                "ssh://git@github.com/valentinyeo/calorie-mcp.git",
                "calorie-mcp",
            ),
        ] {
            let (url, name) = normalize_clone_url(raw).unwrap();
            assert_eq!(url, expected_url);
            assert_eq!(name, expected_name);
        }
    }

    #[test]
    fn normalize_clone_url_rejects_option_injection_and_spaces() {
        for bad in [
            "",
            "   ",
            "--upload-pack=evil",
            "-oProxyCommand=evil",
            "https://example.com/a b",
            "git@github.com:owner/repo .git",
            "https://example.com/\u{7f}",
            "not a url",
            "ftp://example.com/owner/repo",
            "https://example.com/",
        ] {
            assert!(
                normalize_clone_url(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn github_ssh_remotes_convert_to_https() {
        assert_eq!(
            github_ssh_to_https("git@github.com:valentinyeo/calorie-mcp.git").unwrap(),
            "https://github.com/valentinyeo/calorie-mcp.git"
        );
        assert_eq!(
            github_ssh_to_https("ssh://git@github.com/valentinyeo/calorie-mcp").unwrap(),
            "https://github.com/valentinyeo/calorie-mcp.git"
        );
        assert_eq!(github_ssh_to_https("git@gitlab.com:owner/repo.git"), None);
        assert_eq!(github_ssh_to_https("https://github.com/owner/repo"), None);
    }

    fn write_git_config(home: &Path, dir: &str, config: &str) {
        let git = home.join("projects").join(dir).join(".git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("config"), config).unwrap();
    }

    #[test]
    fn read_git_origin_url_reads_only_the_origin_section() {
        let home = temp_home("origin");
        write_git_config(
            &home,
            "repo",
            "[core]\n\trepositoryformatversion = 0\n[remote \"upstream\"]\n\turl = https://github.com/other/repo.git\n[remote \"origin\"]\n\turl = git@github.com:valentinyeo/calorie-mcp.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n[branch \"main\"]\n\tremote = origin\n",
        );
        assert_eq!(
            read_git_origin_url(&home.join("projects/repo")).unwrap(),
            "git@github.com:valentinyeo/calorie-mcp.git"
        );
        write_git_config(
            &home,
            "no-origin",
            "[core]\n\trepositoryformatversion = 0\n[remote \"upstream\"]\n\turl = https://github.com/other/repo.git\n",
        );
        assert_eq!(read_git_origin_url(&home.join("projects/no-origin")), None);
        assert_eq!(read_git_origin_url(&home.join("projects/missing")), None);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn list_project_dirs_with_remotes_reports_known_origins() {
        let home = temp_home("list-remotes");
        write_git_config(
            &home,
            "with-origin",
            "[remote \"origin\"]\n\turl = https://github.com/valentinyeo/multiprompt.git\n",
        );
        std::fs::create_dir_all(home.join("projects/plain")).unwrap();
        let (directories, git_remotes) = list_project_dirs_with_remotes(&home);
        let repo = home
            .join("projects")
            .join("with-origin")
            .to_string_lossy()
            .into_owned();
        assert!(directories.contains(&repo));
        assert_eq!(
            git_remotes.get(&repo).map(String::as_str),
            Some("https://github.com/valentinyeo/multiprompt.git")
        );
        assert_eq!(git_remotes.len(), 1);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn create_project_dir_makes_the_folder_and_stays_idempotent() {
        let home = temp_home("create");
        let first = create_or_clone_project_dir(&home, "calorie-mcp", None).unwrap();
        assert_eq!(
            first.path,
            home.join("projects")
                .join("calorie-mcp")
                .to_string_lossy()
                .into_owned()
        );
        assert!(first.created && !first.cloned);
        assert!(home.join("projects/calorie-mcp").is_dir());
        let second = create_or_clone_project_dir(&home, "calorie-mcp", None).unwrap();
        assert!(!second.created && !second.cloned);
        std::fs::write(home.join("projects/not-a-dir"), "occupied").unwrap();
        assert_eq!(
            create_or_clone_project_dir(&home, "not-a-dir", None).unwrap_err(),
            "A file already exists at that path"
        );
        assert!(create_or_clone_project_dir(&home, "../escape", None).is_err());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn create_project_dir_clones_a_local_bare_repo_and_infers_the_name() {
        let home = temp_home("clone");
        let bare = home.join("fixtures/calorie-mcp.git");
        std::fs::create_dir_all(&bare).unwrap();
        let init = Command::new("git")
            .arg("init")
            .arg("--bare")
            .arg("--quiet")
            .arg(&bare)
            .output()
            .unwrap();
        assert!(init.status.success(), "{:?}", init.stderr);

        let url = file_url(&bare);
        let outcome = create_or_clone_project_dir(&home, "", Some(&url)).unwrap();
        let target = home.join("projects").join("calorie-mcp");
        assert_eq!(outcome.path, target.to_string_lossy().into_owned());
        assert!(outcome.created && outcome.cloned);
        assert!(target.join(".git").is_dir());
        assert_eq!(read_git_origin_url(&target).unwrap(), url);

        // A second clone into the same folder must not overwrite the first one.
        assert_eq!(
            create_or_clone_project_dir(&home, "calorie-mcp", Some(&url)).unwrap_err(),
            format!("Folder already exists: {}", target.display())
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn create_project_dir_reports_git_failures_without_leaving_debris() {
        let home = temp_home("clone-fail");
        let missing = file_url(&home.join("fixtures/absent-repo.git"));
        let error = create_or_clone_project_dir(&home, "absent-repo", Some(&missing)).unwrap_err();
        assert!(!error.is_empty());
        assert!(!home.join("projects/absent-repo").exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn project_dirs_is_bounded_to_500_entries() {
        let home = temp_home("bound");
        for index in 0..600 {
            std::fs::create_dir_all(home.join(format!("projects/repo-{index}"))).unwrap();
        }
        assert_eq!(list_project_dirs(&home).len(), 500);
        std::fs::remove_dir_all(home).unwrap();
    }

    fn under(home: &Path, path: &str) -> String {
        path.split('/')
            .fold(home.to_path_buf(), |acc, part| acc.join(part))
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn hidden_folders_and_worktrees_do_not_use_up_the_cap() {
        let home = temp_home("starve");
        for index in 0..600 {
            std::fs::create_dir_all(home.join(format!("projects/app-wt-{index}"))).unwrap();
            std::fs::create_dir_all(home.join(format!(".tool-{index}"))).unwrap();
        }
        std::fs::create_dir_all(home.join("Documents/GitHub/multibot")).unwrap();
        // Home as the configured folder is scanned first, dotfiles included.
        for configured in [None, Some(home.as_path())] {
            assert!(
                list_project_dirs_from(&home, configured)
                    .contains(&under(&home, "Documents/GitHub/multibot"))
            );
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn project_dirs_discovers_windows_repo_folders() {
        let home = temp_home("windows-roots");
        for path in [
            "Documents/GitHub/multibot/.git",
            "Documents/GitHub/windows-stuff",
            "Documents/GitHub/.hidden",
            "Documents/GitHub/multibot-wt-agent/.git",
            "Documents/letters",
            "GitHub/postbox",
            "source/repos/tool/.git",
        ] {
            std::fs::create_dir_all(home.join(path)).unwrap();
        }
        let expected: Vec<_> = [
            "Documents/GitHub/multibot",
            "Documents/GitHub/windows-stuff",
            "GitHub/postbox",
            "source/repos/tool",
        ]
        .into_iter()
        .map(|path| under(&home, path))
        .collect();
        assert_eq!(list_project_dirs_from(&home, None), expected);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn configured_projects_folder_is_listed_first_and_not_twice() {
        let home = temp_home("configured");
        for path in [
            "Work Stuff/windows-stuff",
            "Work Stuff/repo/.git",
            "Documents/GitHub/multibot/.git",
            "projects/legacy",
        ] {
            std::fs::create_dir_all(home.join(path)).unwrap();
        }
        let custom = parse_projects_root("~/Work Stuff/", &home).unwrap();
        let expected: Vec<_> = [
            "Documents/GitHub/multibot",
            "Work Stuff",
            "Work Stuff/repo",
            "Work Stuff/windows-stuff",
            "projects",
            "projects/legacy",
        ]
        .into_iter()
        .map(|path| under(&home, path))
        .collect();
        assert_eq!(list_project_dirs_from(&home, Some(&custom)), expected);

        // Choosing a folder that is scanned anyway adds only the folder itself.
        let github = parse_projects_root("~/Documents/GitHub", &home).unwrap();
        let expected: Vec<_> = [
            "Documents/GitHub",
            "Documents/GitHub/multibot",
            "projects",
            "projects/legacy",
        ]
        .into_iter()
        .map(|path| under(&home, path))
        .collect();
        assert_eq!(list_project_dirs_from(&home, Some(&github)), expected);

        // A configured folder that is gone must not hide the usual ones.
        let missing = home.join("missing");
        assert_eq!(
            list_project_dirs_from(&home, Some(&missing)),
            list_project_dirs_from(&home, None)
        );

        for index in 0..600 {
            std::fs::create_dir_all(home.join(format!("Work Stuff/bulk-{index}"))).unwrap();
        }
        assert_eq!(list_project_dirs_from(&home, Some(&custom)).len(), 500);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn projects_folder_setting_expands_home_and_rejects_partial_paths() {
        let home = temp_home("parse-root");
        let github = home.join("Documents").join("GitHub");
        assert_eq!(
            parse_projects_root("  ~/Documents/GitHub/ ", &home),
            Some(github.clone())
        );
        assert_eq!(
            parse_projects_root(&github.to_string_lossy(), &home),
            Some(github)
        );
        assert_eq!(parse_projects_root("~", &home), Some(home.clone()));
        assert_eq!(
            parse_projects_root("~\\code", &home),
            Some(home.join("code"))
        );
        for bad in ["", "   ", "projects", "./projects", "../projects", "~other/projects"] {
            assert_eq!(parse_projects_root(bad, &home), None, "{bad:?}");
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn new_projects_land_in_the_configured_folder() {
        let home = temp_home("create-configured");
        let root = home.join("Documents").join("GitHub");
        let outcome = create_or_clone_in(&root, "fresh", None).unwrap();
        assert!(outcome.created);
        assert_eq!(outcome.path, root.join("fresh").to_string_lossy());
        assert!(root.join("fresh").is_dir());
        assert!(!home.join("projects").exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn project_dirs_discovers_unused_repos_and_skips_worktrees() {
        let home = temp_home("discover");
        for path in [
            "projects/.git",
            "projects/zebra/.git",
            "projects/unused/.git",
            "projects/plain",
            "projects/.hidden/.git",
            "projects/repo-wt-agent/.git",
            "code/other/.git",
            "code/not-a-repo",
            "direct/.git",
            "not-a-repo",
        ] {
            std::fs::create_dir_all(home.join(path)).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("projects"), home.join("projects/loop")).unwrap();
        let paths = list_project_dirs(&home);
        let expected: Vec<_> = [
            "code/other",
            "direct",
            "projects",
            "projects/plain",
            "projects/unused",
            "projects/zebra",
        ]
        .into_iter()
        .map(|path| under(&home, path))
        .collect();
        assert_eq!(paths, expected);
        assert_eq!(paths.iter().collect::<BTreeSet<_>>().len(), paths.len());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn parses_github_repos_payload_with_nulls_duplicates_truncation_and_cap() {
        let long_description = format!("  {}  ", "\u{e9}".repeat(200));
        let payload = serde_json::json!([
            {
                "full_name": "Owner/Alpha",
                "html_url": "https://github.com/Owner/Alpha",
                "description": null,
                "private": true,
                "pushed_at": "2026-01-02T03:04:05Z",
                "updated_at": "2025-12-01T00:00:00Z"
            },
            {
                "full_name": "owner/alpha",
                "html_url": "https://github.com/owner/alpha",
                "description": "duplicate must be skipped",
                "private": false
            },
            {
                "full_name": "org/beta",
                "html_url": "https://github.com/org/beta",
                "description": long_description,
                "private": false,
                "pushed_at": null,
                "updated_at": "2025-11-20T00:00:00Z"
            },
            { "full_name": "", "html_url": "https://github.com/empty/name" },
            { "full_name": "no/url", "html_url": "" }
        ]);
        let repos = parse_github_repos_json(&payload.to_string().into_bytes()).unwrap();
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name_with_owner, "Owner/Alpha");
        assert_eq!(repos[0].url, "https://github.com/Owner/Alpha");
        assert!(repos[0].description.is_empty());
        assert!(repos[0].is_private);
        assert_eq!(repos[0].updated_at.as_deref(), Some("2026-01-02T03:04:05Z"));
        assert_eq!(repos[1].name_with_owner, "org/beta");
        assert!(!repos[1].is_private);
        assert_eq!(repos[1].description, "\u{e9}".repeat(160));
        assert_eq!(repos[1].updated_at.as_deref(), Some("2025-11-20T00:00:00Z"));

        let many: Vec<_> = (0..130)
            .map(|index| {
                serde_json::json!({
                    "full_name": format!("owner/repo-{index}"),
                    "html_url": format!("https://github.com/owner/repo-{index}")
                })
            })
            .collect();
        let capped = parse_github_repos_json(&serde_json::Value::Array(many).to_string().into_bytes())
            .unwrap();
        assert_eq!(capped.len(), 100);
        assert_eq!(capped.last().unwrap().name_with_owner, "owner/repo-99");
        assert!(parse_github_repos_json(b"not json").is_none());
    }

    #[test]
    fn github_repos_cache_round_trips_ttl_and_rejects_corrupt_or_oversize_files() {
        let home = temp_home("gh-cache");
        let path = home.join(".multibot/github-repos-cache.json");
        assert_eq!(load_cached_github_repos(&home, 1_000), (Vec::new(), false));
        let repos = vec![GitHubRepoSummary {
            name_with_owner: "valentinyeo/multiprompt".into(),
            url: "https://github.com/valentinyeo/multiprompt".into(),
            description: "Chat workspace".into(),
            is_private: false,
            updated_at: Some("2026-01-01T00:00:00Z".into()),
        }];
        let fetched_at = 1_000_000;
        save_cached_github_repos(&home, fetched_at, &repos).unwrap();
        assert!(path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(
            load_cached_github_repos(&home, fetched_at),
            (repos.clone(), true)
        );
        assert_eq!(
            load_cached_github_repos(&home, fetched_at + 299_999),
            (repos.clone(), true)
        );
        assert_eq!(
            load_cached_github_repos(&home, fetched_at + 300_000),
            (repos.clone(), false)
        );
        assert_eq!(
            load_cached_github_repos(&home, fetched_at - 1),
            (repos.clone(), false)
        );

        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(
            load_cached_github_repos(&home, fetched_at),
            (Vec::new(), false)
        );
        std::fs::write(&path, vec![b' '; 512 * 1024 + 1]).unwrap();
        assert_eq!(
            load_cached_github_repos(&home, fetched_at),
            (Vec::new(), false)
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn has_gh_auth_config_detects_the_hosts_file() {
        let home = temp_home("gh-auth");
        if std::env::var_os("MULTIBOT_DISABLE_GH_REPOS").is_some_and(|value| value == "1") {
            assert!(!has_gh_auth_config(&home));
            std::fs::remove_dir_all(home).unwrap();
            return;
        }
        let env_token = ["GH_TOKEN", "GITHUB_TOKEN"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()));
        #[cfg(windows)]
        let app_data_hosts = std::env::var_os("APPDATA").is_some_and(|app_data| {
            Path::new(&app_data).join("GitHub CLI/hosts.yml").is_file()
        });
        #[cfg(not(windows))]
        let app_data_hosts = false;
        if !env_token && !app_data_hosts {
            assert!(!has_gh_auth_config(&home));
        }
        let gh_dir = home.join(".config/gh");
        std::fs::create_dir_all(&gh_dir).unwrap();
        std::fs::write(gh_dir.join("hosts.yml"), "github.com:\n").unwrap();
        assert!(has_gh_auth_config(&home));
        std::fs::remove_dir_all(home).unwrap();
    }
}
