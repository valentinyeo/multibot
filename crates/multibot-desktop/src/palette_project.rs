//! Create and clone rows for the new-session project picker (`Ctrl+T` → project pill).
use super::*;
use std::collections::BTreeSet;

/// A folder name the daemon accepts in its projects folder: never a path, never a flag.
pub(crate) fn is_valid_new_project_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with(['.', '-'])
        && !name.contains("..")
}

/// Turns a typed folder name into a valid one, normalizing spaces to hyphens.
pub(crate) fn normalize_new_project_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with(['-', '.'])
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return None;
    }
    if is_valid_new_project_name(trimmed) {
        return Some(trimmed.to_string());
    }
    if !trimmed.chars().any(|c| c.is_ascii_whitespace()) {
        return None;
    }
    let slug = trimmed
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let slug = slug.trim_matches(|c| c == '-' || c == '.').to_string();
    is_valid_new_project_name(&slug).then_some(slug)
}

/// The clone URL and inferred folder for a pasted git URL or GitHub `owner/repo`.
pub(crate) fn parse_clone_query(raw: &str) -> Option<(String, String)> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.starts_with('-')
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = if ["https://", "http://", "ssh://"]
        .into_iter()
        .any(|scheme| raw.starts_with(scheme))
    {
        raw.to_string()
    } else if let Some(rest) = raw.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        if host.is_empty() || !path.contains('/') {
            return None;
        }
        raw.to_string()
    } else {
        let (owner, repo) = raw.split_once('/')?;
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        if !is_valid_new_project_name(owner) || !is_valid_new_project_name(repo) {
            return None;
        }
        format!("https://github.com/{owner}/{repo}.git")
    };
    let trimmed = url.trim_end_matches('/');
    let tail = match trimmed.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => trimmed.split_once(':').map_or(trimmed, |(_, path)| path),
    };
    let last = tail.rsplit('/').next().unwrap_or_default();
    let folder = last.strip_suffix(".git").unwrap_or(last);
    is_valid_new_project_name(folder).then(|| (url.clone(), folder.to_string()))
}

/// Last non-empty segment of a Unix or Windows path.
pub(crate) fn folder_leaf(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

fn project_row(id: String, label: String, chord: String) -> PaletteRow {
    PaletteRow::Command {
        id,
        label,
        chord,
        category: PaletteCategory::Sessions,
        destructive: false,
        match_rank: 0,
        frecency: 0,
    }
}

fn clone_row(host: &str, folder: &str, url: &str, label: String, target: String) -> PaletteRow {
    let display = super::launcher::host_display_label(host);
    project_row(
        format!(
            "pal-draft-clone-project:{}",
            serde_json::to_string(&(host, folder, url)).unwrap()
        ),
        label,
        format!("{display} · {target}"),
    )
}

impl MultibotView {
    /// Where `host` puts a new project called `name`, as shown under create and clone rows.
    pub(super) fn project_target_label(&self, host: &str, name: &str) -> String {
        if host.eq_ignore_ascii_case("localhost") {
            self.settings.local_project_label(name)
        } else {
            format!("~/projects/{name}")
        }
    }

    /// Connected servers, with the draft's own server first so it is the top create target.
    pub(crate) fn connected_project_hosts(&self) -> Vec<String> {
        let mut hosts: Vec<_> = self
            .connection
            .host_txs
            .iter()
            .filter(|(_, tx)| !tx.is_closed())
            .map(|(host, _)| host.clone())
            .collect();
        if hosts.is_empty()
            && self.connection.host_txs.is_empty()
            && self
                .connection
                .daemon_tx
                .as_ref()
                .is_some_and(|tx| !tx.is_closed())
        {
            hosts.push(self.current_host_label().to_string());
        }
        hosts.sort();
        let draft_host = self
            .chat_state
            .draft_session
            .as_ref()
            .map(|draft| draft.host.as_str());
        hosts.sort_by_key(|host| Some(host.as_str()) != draft_host);
        hosts
    }

    /// Clone rows for a pasted git URL or `owner/repo` targeting `target_hosts`.
    pub(super) fn draft_project_custom_clone_rows(
        &self,
        raw: &str,
        choices: &[(String, Option<String>)],
        target_hosts: &[String],
    ) -> Vec<PaletteRow> {
        let Some((url, folder)) = parse_clone_query(raw) else {
            return Vec::new();
        };
        let has_folder = |host: &str, folder: &str| {
            choices.iter().any(|(choice_host, cwd)| {
                choice_host == host && cwd.as_deref().is_some_and(|p| folder_leaf(p) == folder)
            })
        };
        target_hosts
            .iter()
            .filter(|host| !has_folder(host.as_str(), folder.as_str()))
            .map(|host| {
                let display = super::launcher::host_display_label(host);
                let label = format!("Clone {raw} onto {display}");
                clone_row(host, &folder, &url, label, self.project_target_label(host, &folder))
            })
            .collect()
    }

    /// Clone and create rows shown below the matching folders in the project picker.
    pub(super) fn draft_project_create_rows(
        &self,
        raw: &str,
        choices: &[(String, Option<String>)],
        target_hosts: &[String],
    ) -> Vec<PaletteRow> {
        if raw.is_empty() || target_hosts.is_empty() {
            return Vec::new();
        }
        if parse_clone_query(raw).is_some() {
            return self.draft_project_custom_clone_rows(raw, choices, target_hosts);
        }
        let has_folder = |host: &str, folder: &str| {
            choices.iter().any(|(choice_host, cwd)| {
                choice_host == host && cwd.as_deref().is_some_and(|p| folder_leaf(p) == folder)
            })
        };
        let mut rows = Vec::new();
        let query = raw.to_lowercase();
        let mut offered = BTreeSet::new();
        for (source_host, cwd) in choices {
            let Some(path) = cwd else { continue };
            let folder = folder_leaf(path);
            let Some(url) = self
                .connection
                .host_project_remotes
                .get(source_host)
                .and_then(|remotes| remotes.get(path))
                // Local or file:// origins only exist on their own server.
                .filter(|url| parse_clone_query(url).is_some())
            else {
                continue;
            };
            if !folder.to_lowercase().contains(&query) || !is_valid_new_project_name(folder) {
                continue;
            }
            for host in target_hosts
                .iter()
                .filter(|host| *host != source_host && !has_folder(host.as_str(), folder))
            {
                if offered.insert((host.clone(), folder.to_string())) {
                    let display = super::launcher::host_display_label(host);
                    rows.push(clone_row(
                        host,
                        folder,
                        url,
                        format!("Clone {folder} onto {display}"),
                        self.project_target_label(host, folder),
                    ));
                }
            }
        }
        if let Some(name) = normalize_new_project_name(raw) {
            for host in target_hosts
                .iter()
                .filter(|host| !has_folder(host.as_str(), &name))
            {
                let display = super::launcher::host_display_label(host);
                rows.push(project_row(
                    format!(
                        "pal-draft-create-project:{}",
                        serde_json::to_string(&(host, name.as_str())).unwrap()
                    ),
                    format!("Create folder “{name}” on {display}"),
                    format!("{display} · {}", self.project_target_label(host, &name)),
                ));
            }
        }
        rows
    }

    /// Create or clone rows shown below the matching folders in the directory picker.
    pub(super) fn directory_picker_create_rows(
        &self,
        raw: &str,
        host: &str,
        directories: &[String],
    ) -> Vec<PaletteRow> {
        if raw.is_empty() {
            return Vec::new();
        }
        let has_folder = |folder: &str| {
            directories.iter().any(|path| folder_leaf(path) == folder)
                || self
                    .connection
                    .host_project_dirs
                    .get(host)
                    .into_iter()
                    .flatten()
                    .any(|path| folder_leaf(path) == folder)
        };
        if let Some((url, folder)) = parse_clone_query(raw) {
            if has_folder(&folder) {
                return Vec::new();
            }
            return vec![project_row(
                format!(
                    "pal-dir-clone-project:{}",
                    serde_json::to_string(&(host, folder.as_str(), url.as_str())).unwrap()
                ),
                format!("Clone {raw} onto {host}"),
                format!("{host} · {}", self.project_target_label(host, &folder)),
            )];
        }
        if let Some(name) = normalize_new_project_name(raw)
            && !has_folder(&name)
        {
            return vec![project_row(
                format!(
                    "pal-dir-create-project:{}",
                    serde_json::to_string(&(host, name.as_str())).unwrap()
                ),
                format!("Create folder “{name}” on {host}"),
                format!("{host} · {}", self.project_target_label(host, &name)),
            )];
        }
        Vec::new()
    }

    /// Asks `host` to create (or clone into) `<name>` in its projects folder for a
    /// directory-picker spawn.
    pub(super) fn request_directory_project_dir(
        &mut self,
        agent: AgentKind,
        host: String,
        name: String,
        clone_url: Option<String>,
    ) {
        let progress = if clone_url.is_some() {
            format!("Cloning {name} onto {host}…")
        } else {
            format!("Creating {name} on {host}…")
        };
        let sent = self.tx_for_host(&host).is_some_and(|tx| {
            tx.send(ClientRequest::CreateProjectDir { name, clone_url })
                .is_ok()
        });
        self.selection.pending_spawn_dir = sent.then(|| PendingSpawnDir {
            host: host.clone(),
            agent,
        });
        self.notice = Some(if sent {
            progress
        } else {
            format!("Not connected to {host}.")
        });
    }

    /// Asks `host` to create (or clone into) `<name>` in its projects folder; the reply binds
    /// the draft.
    pub(super) fn request_project_dir(
        &mut self,
        host: String,
        name: String,
        clone_url: Option<String>,
    ) {
        if self.chat_state.draft_session.is_none() {
            return;
        }
        let progress = if clone_url.is_some() {
            format!("Cloning {name} onto {host}…")
        } else {
            format!("Creating {name} on {host}…")
        };
        let sent = self.tx_for_host(&host).is_some_and(|tx| {
            tx.send(ClientRequest::CreateProjectDir { name, clone_url })
                .is_ok()
        });
        if let Some(draft) = &mut self.chat_state.draft_session {
            draft.open_picker = None;
            draft.pending_project_dir_host = sent.then(|| host.clone());
        }
        self.notice = Some(if sent {
            progress
        } else {
            format!("Not connected to {host}.")
        });
    }

    /// Binds the open draft to a folder `host` just created or cloned for it.
    pub(crate) fn on_project_dir_ready(
        &mut self,
        host: &str,
        path: String,
        created: bool,
        cloned: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(pending) = self.selection.pending_spawn_dir.clone()
            && pending.host.as_str() == host
        {
            self.selection.pending_spawn_dir = None;
            self.spawn_new_session_on_host(host, pending.agent, path, None, None, cx);
            return true;
        }
        let Some(draft) = self
            .chat_state
            .draft_session
            .as_mut()
            .filter(|draft| draft.pending_project_dir_host.as_deref() == Some(host))
        else {
            return false;
        };
        let folder = folder_leaf(&path).to_string();
        draft.pending_project_dir_host = None;
        draft.host = host.to_string();
        draft.cwd = Some(path);
        draft.open_picker = None;
        self.selection.selected_session_host = Some(host.to_string());
        self.notice = if cloned {
            Some(format!("Cloned {folder} on {host}"))
        } else if created {
            Some(format!("Created {folder} on {host}"))
        } else {
            None
        };
        self.request_draft_commands();
        self.spawn_shell_draft(cx);
        true
    }

    /// Clears the draft's pending create when `host` reports it failed.
    pub(crate) fn on_create_project_failed(&mut self, host: &str) -> bool {
        let mut handled = false;
        if let Some(draft) = self.chat_state.draft_session.as_mut()
            && draft.pending_project_dir_host.as_deref() == Some(host)
        {
            draft.pending_project_dir_host = None;
            handled = true;
        }
        if self
            .selection
            .pending_spawn_dir
            .as_ref()
            .is_some_and(|pending| pending.host.as_str() == host)
        {
            self.selection.pending_spawn_dir = None;
            handled = true;
        }
        handled
    }
}

#[cfg(test)]
mod tests {
    use super::{is_valid_new_project_name, parse_clone_query};

    #[test]
    fn new_project_names_match_the_daemon_rule() {
        for name in ["calorie-mcp", "a", "repo.v2", "my_app", "X1"] {
            assert!(is_valid_new_project_name(name), "{name}");
        }
        let too_long = "a".repeat(129);
        for name in [
            "", ".", "..", ".hidden", "-flag", "../evil", "a/b", "a\\b", "a..b", "with space",
            "ümlaut", too_long.as_str(),
        ] {
            assert!(!is_valid_new_project_name(name), "{name}");
        }
        assert!(is_valid_new_project_name(&"a".repeat(128)));
    }

    #[test]
    fn clone_queries_infer_the_folder() {
        let github = "https://github.com/valentinyeo/calorie-mcp.git";
        for (query, url) in [
            ("valentinyeo/calorie-mcp", github),
            ("valentinyeo/calorie-mcp.git", github),
            (github, github),
            (
                "https://github.com/valentinyeo/calorie-mcp/",
                "https://github.com/valentinyeo/calorie-mcp/",
            ),
            (
                "git@github.com:valentinyeo/calorie-mcp.git",
                "git@github.com:valentinyeo/calorie-mcp.git",
            ),
            (
                "ssh://git@host.example/team/calorie-mcp",
                "ssh://git@host.example/team/calorie-mcp",
            ),
        ] {
            assert_eq!(
                parse_clone_query(query),
                Some((url.to_string(), "calorie-mcp".to_string())),
                "{query}"
            );
        }
    }

    #[test]
    fn clone_queries_reject_paths_flags_and_plain_names() {
        for query in [
            "",
            "calorie-mcp",
            "../evil",
            "-flag",
            "-o/evil",
            "owner/repo/extra",
            "owner/",
            "/repo",
            "owner/../x",
            "owner/repo name",
            "https://github.com",
            "https://github.com/",
            "git@github.com:repo",
            "git@:owner/repo",
            "file:///tmp/repo",
        ] {
            assert_eq!(parse_clone_query(query), None, "{query}");
        }
    }
}
