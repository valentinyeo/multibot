use std::collections::BTreeSet;
use std::path::Path;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_dirs_is_bounded_to_500_entries() {
        let home = std::env::temp_dir().join(format!(
            "multibot-project-dirs-bound-{}",
            std::process::id()
        ));
        for index in 0..600 {
            std::fs::create_dir_all(home.join(format!("projects/repo-{index}"))).unwrap();
        }
        assert_eq!(list_project_dirs(&home).len(), 500);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn project_dirs_discovers_unused_repos_and_skips_worktrees() {
        let home =
            std::env::temp_dir().join(format!("multibot-project-dirs-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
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
        .map(|path| home.join(path).to_string_lossy().into_owned())
        .collect();
        assert_eq!(paths, expected);
        assert_eq!(paths.iter().collect::<BTreeSet<_>>().len(), paths.len());
        std::fs::remove_dir_all(home).unwrap();
    }
}
