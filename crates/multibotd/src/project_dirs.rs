use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

/// A repository's `.git/config` is tiny; anything larger is not a file we parse.
const MAX_GIT_CONFIG_BYTES: u64 = 64 * 1024;

pub(crate) fn list_project_dirs(home: &Path) -> Vec<String> {
    let mut directories = BTreeSet::new();
    let projects = home.join("projects");
    if projects.is_dir() {
        directories.insert(projects.to_string_lossy().into_owned());
    }
    let mut remaining = 500usize - directories.len();
    for root in ["projects", "code", "src", "repos", "work", "dev", ""] {
        let Ok(entries) = std::fs::read_dir(home.join(root)) else {
            continue;
        };
        for entry in entries.take(remaining) {
            remaining -= 1;
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name.contains("-wt-") {
                continue;
            }
            // Do not traverse symlinks, including links back to a project root.
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = entry.path();
            if root != "projects" && !path.join(".git").exists() {
                continue;
            }
            directories.insert(path.to_string_lossy().into_owned());
        }
        if remaining == 0 {
            break;
        }
    }
    directories.into_iter().collect()
}

/// What `create_or_clone_project_dir` did, so the client can confirm before it refreshes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ProjectDirOutcome {
    pub(crate) path: String,
    pub(crate) created: bool,
    pub(crate) cloned: bool,
}

/// A folder name under `~/projects`. Never a path: no separators, no `..`, no leading dot.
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

pub(crate) fn create_or_clone_project_dir(
    home: &Path,
    name: &str,
    clone_url: Option<&str>,
) -> Result<ProjectDirOutcome, String> {
    let mut normalized = clone_url.map(normalize_clone_url).transpose()?;
    let name = match normalized.as_ref() {
        Some((_, inferred)) if name.trim().is_empty() => inferred.clone(),
        _ => validate_project_name(name)?,
    };
    let projects = home.join("projects");
    std::fs::create_dir_all(&projects)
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
    use std::path::PathBuf;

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
        .map(|path| {
            path.split('/')
                .fold(home.clone(), |acc, part| acc.join(part))
                .to_string_lossy()
                .into_owned()
        })
        .collect();
        assert_eq!(paths, expected);
        assert_eq!(paths.iter().collect::<BTreeSet<_>>().len(), paths.len());
        std::fs::remove_dir_all(home).unwrap();
    }
}
