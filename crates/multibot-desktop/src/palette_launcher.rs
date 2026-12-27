//! Unified keyboard-first `Ctrl+T` scoped launcher for local PC, VPS folders,
//! and GitHub repositories (`DraftProjectPicker` and `DraftCloneTarget`).
use super::*;
use multibot_proto::LocalWindowsShell;
use std::collections::{BTreeMap, HashMap};

pub(super) const DRAFT_LAUNCHER_PLACEHOLDER: &str =
    "Search folders, servers, or GitHub repos…";
pub(super) const DRAFT_CLONE_TARGET_PLACEHOLDER: &str = "Choose server to open or clone…";
pub(super) const DRAFT_GITHUB_EMPTY_ROW_ID: &str = "pal-draft-github-empty";

const LAUNCHER_HARNESSES: [(AgentKind, &str, &str); 5] = [
    (AgentKind::Claude, "Claude", "palette-harness-claude"),
    (
        AgentKind::Antigravity,
        "Antigravity",
        "palette-harness-antigravity",
    ),
    (AgentKind::Codex, "Codex", "palette-harness-codex"),
    (AgentKind::Pi, "Pi", "palette-harness-pi"),
    (AgentKind::Shell, "Shell", "palette-harness-shell"),
];

const LAUNCHER_WINDOWS_SHELLS: [(LocalWindowsShell, &str); 2] = [
    (LocalWindowsShell::Pwsh, "palette-windows-shell-pwsh"),
    (LocalWindowsShell::Cmd, "palette-windows-shell-cmd"),
];

const GITHUB_DESCRIPTION_MAX_CHARS: usize = 72;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum DraftLauncherScope {
    #[default]
    All,
    Host(String),
    GitHub,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResolvedLauncherScope {
    All,
    Hosts(Vec<String>),
    GitHub,
}

impl ResolvedLauncherScope {
    pub(crate) fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub(crate) fn is_github(&self) -> bool {
        matches!(self, Self::GitHub)
    }

    pub(crate) fn includes_host(&self, host: &str) -> bool {
        match self {
            Self::Hosts(hosts) => hosts.iter().any(|candidate| candidate == host),
            Self::All | Self::GitHub => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedDraftLauncherFilter {
    pub(crate) effective_scope: ResolvedLauncherScope,
    pub(crate) query: String,
    pub(crate) tokens: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergedGitHubRepo {
    pub(crate) repo: GitHubRepoSummary,
    /// `(host, path)` pairs across connected hosts whose `origin` remote matches this repo.
    pub(crate) cloned_on: Vec<(String, String)>,
}

/// Friendly display label for a connected host (`localhost` -> `"This PC"`).
pub(crate) fn host_display_label(host: &str) -> &str {
    if host.eq_ignore_ascii_case("localhost") {
        "This PC"
    } else {
        host
    }
}

/// Ordered scope tabs for the launcher bar and `Tab` / `Shift+Tab` cycling.
pub(crate) fn available_launcher_scopes(connected_hosts: &[String]) -> Vec<DraftLauncherScope> {
    let mut scopes = Vec::with_capacity(connected_hosts.len() + 2);
    scopes.push(DraftLauncherScope::All);
    scopes.extend(connected_hosts.iter().cloned().map(DraftLauncherScope::Host));
    scopes.push(DraftLauncherScope::GitHub);
    scopes
}

/// Advances or reverses the active launcher scope cyclically.
pub(crate) fn cycle_launcher_scope(
    current: &DraftLauncherScope,
    connected_hosts: &[String],
    reverse: bool,
) -> DraftLauncherScope {
    let scopes = available_launcher_scopes(connected_hosts);
    let idx = scopes.iter().position(|scope| scope == current).unwrap_or(0);
    let next = if reverse {
        (idx + scopes.len() - 1) % scopes.len()
    } else {
        (idx + 1) % scopes.len()
    };
    scopes[next].clone()
}

fn split_leading_token(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim_start())),
        None => Some((trimmed, "")),
    }
}

fn split_lower_tokens(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|tok| !tok.is_empty())
        .collect()
}

fn host_matches_scope_token(host: &str, token_lower: &str) -> bool {
    if token_lower.len() < 2 || host.eq_ignore_ascii_case("localhost") {
        return false;
    }
    let host_lower = host.to_lowercase();
    if host_lower.starts_with(token_lower) {
        return true;
    }
    host_lower
        .split(|c: char| c == '-' || c == '_' || c == '.' || c.is_whitespace())
        .any(|segment| !segment.is_empty() && segment == token_lower)
}

/// Resolves the effective scope and remaining query tokens from an explicit pill selection
/// and the raw search box text, applying smart leading-token narrowing when in `All`.
pub(crate) fn resolve_draft_launcher_filter(
    explicit_scope: &DraftLauncherScope,
    raw_query: &str,
    connected_hosts: &[String],
) -> ResolvedDraftLauncherFilter {
    let trimmed = raw_query.trim();
    match explicit_scope {
        DraftLauncherScope::Host(host) => ResolvedDraftLauncherFilter {
            effective_scope: ResolvedLauncherScope::Hosts(vec![host.clone()]),
            query: trimmed.to_string(),
            tokens: split_lower_tokens(trimmed),
        },
        DraftLauncherScope::GitHub => ResolvedDraftLauncherFilter {
            effective_scope: ResolvedLauncherScope::GitHub,
            query: trimmed.to_string(),
            tokens: split_lower_tokens(trimmed),
        },
        DraftLauncherScope::All => {
            let Some((first, after_first)) = split_leading_token(trimmed) else {
                return ResolvedDraftLauncherFilter {
                    effective_scope: ResolvedLauncherScope::All,
                    query: String::new(),
                    tokens: Vec::new(),
                };
            };
            let local_host = connected_hosts
                .iter()
                .find(|host| host.eq_ignore_ascii_case("localhost"));

            if first.eq_ignore_ascii_case("this")
                && let Some((second, after_second)) = split_leading_token(after_first)
                && second.eq_ignore_ascii_case("pc")
                && let Some(local) = local_host
            {
                let remaining = after_second.trim().to_string();
                return ResolvedDraftLauncherFilter {
                    effective_scope: ResolvedLauncherScope::Hosts(vec![local.clone()]),
                    tokens: split_lower_tokens(&remaining),
                    query: remaining,
                };
            }

            let first_lower = first.to_lowercase();
            if matches!(first_lower.as_str(), "github" | "gh") {
                let remaining = after_first.trim().to_string();
                return ResolvedDraftLauncherFilter {
                    effective_scope: ResolvedLauncherScope::GitHub,
                    tokens: split_lower_tokens(&remaining),
                    query: remaining,
                };
            }

            if matches!(first_lower.as_str(), "local" | "pc" | "localhost")
                && let Some(local) = local_host
            {
                let remaining = after_first.trim().to_string();
                return ResolvedDraftLauncherFilter {
                    effective_scope: ResolvedLauncherScope::Hosts(vec![local.clone()]),
                    tokens: split_lower_tokens(&remaining),
                    query: remaining,
                };
            }

            let matched_hosts: Vec<String> = connected_hosts
                .iter()
                .filter(|host| host_matches_scope_token(host, &first_lower))
                .cloned()
                .collect();
            if !matched_hosts.is_empty() {
                let remaining = after_first.trim().to_string();
                return ResolvedDraftLauncherFilter {
                    effective_scope: ResolvedLauncherScope::Hosts(matched_hosts),
                    tokens: split_lower_tokens(&remaining),
                    query: remaining,
                };
            }

            ResolvedDraftLauncherFilter {
                effective_scope: ResolvedLauncherScope::All,
                tokens: split_lower_tokens(trimmed),
                query: trimmed.to_string(),
            }
        }
    }
}

/// Normalizes a GitHub git remote URL (`https://github.com/owner/repo(.git)`,
/// `git@github.com:owner/repo(.git)`, `ssh://git@github.com/owner/repo(.git)`)
/// to canonical lowercase `"owner/repo"`.
pub(crate) fn normalize_github_remote_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let path = if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("ssh://"))
    {
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let host = host_port.split_once(':').map_or(host_port, |(host, _)| host);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else {
        let rest = trimmed.strip_prefix("git@")?;
        let (host, path) = rest.split_once(':')?;
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    };
    let path = path.trim_start_matches('/').trim_end_matches('/');
    let mut parts = path.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!(
        "{}/{}",
        owner.to_ascii_lowercase(),
        repo.to_ascii_lowercase()
    ))
}

/// Folder name inferred from a `GitHubRepoSummary`.
pub(crate) fn github_repo_folder_name(repo: &GitHubRepoSummary) -> &str {
    let trimmed = repo.name_with_owner.trim().trim_end_matches('/');
    let leaf = trimmed.rsplit('/').next().unwrap_or(trimmed);
    leaf.strip_suffix(".git").unwrap_or(leaf)
}

/// Clone URL to pass to `ClientRequest::CreateProjectDir` for a GitHub repo.
pub(crate) fn github_repo_clone_url(repo: &GitHubRepoSummary) -> String {
    let trimmed = repo.url.trim();
    if trimmed.is_empty() {
        format!("https://github.com/{}.git", repo.name_with_owner.trim())
    } else if trimmed.ends_with(".git") {
        trimmed.to_string()
    } else {
        format!("{}.git", trimmed.trim_end_matches('/'))
    }
}

/// Merges cached GitHub repos across connected hosts, deduplicating by lowercase
/// `owner/repo` (keeping the newest `updated_at`), and attaches every matching
/// `(host, path)` checkout found in `host_project_remotes`.
pub(crate) fn merge_github_repos(
    connected_hosts: &[String],
    host_github_repos: &HashMap<String, Vec<GitHubRepoSummary>>,
    host_project_remotes: &HashMap<String, BTreeMap<String, String>>,
) -> Vec<MergedGitHubRepo> {
    let mut by_slug: HashMap<String, GitHubRepoSummary> = HashMap::new();
    for host in connected_hosts {
        let Some(repos) = host_github_repos.get(host) else {
            continue;
        };
        for repo in repos {
            let slug = repo.name_with_owner.trim().to_ascii_lowercase();
            if slug.is_empty() {
                continue;
            }
            let should_replace = by_slug
                .get(&slug)
                .is_none_or(|existing| repo.updated_at > existing.updated_at);
            if should_replace {
                by_slug.insert(slug, repo.clone());
            }
        }
    }

    let mut cloned_by_slug: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for host in connected_hosts {
        let Some(remotes) = host_project_remotes.get(host) else {
            continue;
        };
        for (path, remote_url) in remotes {
            if let Some(slug) = normalize_github_remote_slug(remote_url) {
                cloned_by_slug
                    .entry(slug)
                    .or_default()
                    .push((host.clone(), path.clone()));
            }
        }
    }

    let mut merged: Vec<MergedGitHubRepo> = by_slug
        .into_iter()
        .map(|(slug, repo)| {
            let cloned_on = cloned_by_slug.remove(&slug).unwrap_or_default();
            MergedGitHubRepo { repo, cloned_on }
        })
        .collect();
    merged.sort_by(|a, b| {
        b.repo
            .updated_at
            .cmp(&a.repo.updated_at)
            .then_with(|| {
                a.repo
                    .name_with_owner
                    .to_ascii_lowercase()
                    .cmp(&b.repo.name_with_owner.to_ascii_lowercase())
            })
    });
    merged
}

/// Every whitespace-split query token must appear somewhere in the row's searchable text.
pub(crate) fn matches_all_tokens(haystack: &str, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let lowered = haystack.to_lowercase();
    tokens.iter().all(|token| lowered.contains(token.as_str()))
}

fn truncate_description(description: &str) -> String {
    let compact = description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if compact.chars().count() <= GITHUB_DESCRIPTION_MAX_CHARS {
        return compact;
    }
    let mut out: String = compact.chars().take(GITHUB_DESCRIPTION_MAX_CHARS).collect();
    out.push('…');
    out
}

/// Concise single-line detail string for a GitHub repository row.
pub(crate) fn format_github_repo_detail(entry: &MergedGitHubRepo) -> String {
    let mut parts = Vec::new();
    if entry.repo.is_private {
        parts.push("Private".to_string());
    }
    if entry.cloned_on.is_empty() {
        parts.push("Clone…".to_string());
    } else {
        let mut unique_hosts: Vec<&str> = Vec::new();
        for (host, _) in &entry.cloned_on {
            let display = host_display_label(host);
            if !unique_hosts.contains(&display) {
                unique_hosts.push(display);
            }
        }
        parts.push(format!("On {}", unique_hosts.join(", ")));
    }
    let desc = truncate_description(&entry.repo.description);
    if !desc.is_empty() {
        parts.push(desc);
    }
    parts.join(" · ")
}

fn launcher_row(id: String, label: String, chord: String) -> PaletteRow {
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

impl MultibotView {
    pub(super) fn merged_github_repos(&self) -> Vec<MergedGitHubRepo> {
        let hosts = self.connected_project_hosts();
        merge_github_repos(
            &hosts,
            &self.connection.host_github_repos,
            &self.connection.host_project_remotes,
        )
    }

    pub(super) fn set_draft_launcher_scope(
        &mut self,
        scope: DraftLauncherScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.palette_state.mode, PaletteMode::DraftProjectPicker { .. }) {
            return;
        }
        self.palette_state.mode = PaletteMode::DraftProjectPicker { scope };
        self.palette_state.selected_index = 0;
        self.palette_state.scroll_handle.scroll_to_item(0);
        self.inputs
            .palette_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn select_draft_launcher_agent(
        &mut self,
        agent: AgentKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = &mut self.chat_state.draft_session else {
            return;
        };
        let changed = draft.agent != agent;
        draft.agent = agent;
        draft.open_picker = None;
        if changed {
            self.chat_state.draft_options = multibot_proto::SessionOptions::default();
            self.request_draft_commands();
        }
        self.inputs
            .palette_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn select_draft_windows_shell(
        &mut self,
        shell: LocalWindowsShell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = &mut self.chat_state.draft_session {
            draft.windows_shell = shell;
        }
        self.inputs
            .palette_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Program a Shell opened on `This PC` would run, while the draft is a Shell.
    fn draft_windows_shell(&self) -> Option<LocalWindowsShell> {
        self.chat_state
            .draft_session
            .as_ref()
            .filter(|draft| draft.agent == AgentKind::Shell)
            .map(|draft| draft.windows_shell)
    }

    pub(super) fn return_from_draft_clone_target(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let PaletteMode::DraftCloneTarget {
            return_scope,
            return_query,
            ..
        } = self.palette_state.mode.clone()
        else {
            return false;
        };
        self.palette_state.mode = PaletteMode::DraftProjectPicker {
            scope: return_scope,
        };
        self.palette_state.selected_index = 0;
        self.palette_state.scroll_handle.scroll_to_item(0);
        if let Some(window) = window {
            self.inputs.palette_input.update(cx, |input, cx| {
                input.set_placeholder(DRAFT_LAUNCHER_PLACEHOLDER, window, cx);
                input.set_value(return_query, window, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
        true
    }

    pub(super) fn build_draft_project_picker_rows(
        &self,
        explicit_scope: &DraftLauncherScope,
        query: &str,
    ) -> Vec<PaletteRow> {
        let connected_hosts = self.connected_project_hosts();
        let resolved = resolve_draft_launcher_filter(explicit_scope, query, &connected_hosts);
        let all_choices = self.draft_project_choices();
        let merged_repos = self.merged_github_repos();
        let windows_shell = self.draft_windows_shell();

        let build_folder_rows = |allowed_hosts: Option<&[String]>| -> Vec<PaletteRow> {
            let mut matches: Vec<_> = all_choices
                .iter()
                .filter(|(host, _)| {
                    allowed_hosts
                        .is_none_or(|hosts| hosts.iter().any(|allowed| allowed == host))
                })
                .filter_map(|(host, cwd)| {
                    let display = host_display_label(host);
                    let label = cwd
                        .as_deref()
                        .map_or(folder_rank::NO_PROJECT_LABEL, project::folder_leaf)
                        .to_string();
                    let mut detail = display.to_string();
                    if let Some(shell) =
                        windows_shell.filter(|_| host.eq_ignore_ascii_case("localhost"))
                    {
                        detail = format!("{detail} · {}", shell.label());
                    }
                    if let Some(path) = cwd {
                        detail = format!("{detail} · {path}");
                    }
                    let haystack = format!(
                        "{label} {host} {display} {}",
                        cwd.as_deref().unwrap_or("")
                    );
                    if !matches_all_tokens(&haystack, &resolved.tokens) {
                        return None;
                    }
                    let id = format!(
                        "pal-draft-project:{}",
                        serde_json::to_string(&(host, cwd)).unwrap()
                    );
                    let quality = folder_rank::text_match(cwd.as_deref(), &resolved.tokens);
                    Some((quality, launcher_row(id, label, detail)))
                })
                .collect();
            // Stable, so rows that match equally well keep the workspace and usage order.
            matches.sort_by_key(|(quality, _)| *quality);
            matches.into_iter().map(|(_, row)| row).collect()
        };

        let build_github_rows = || -> (Vec<PaletteRow>, Vec<String>) {
            let mut rows = Vec::new();
            let mut slugs = Vec::new();
            for entry in &merged_repos {
                let detail = format_github_repo_detail(entry);
                let host_names = entry
                    .cloned_on
                    .iter()
                    .map(|(host, _)| format!("{host} {}", host_display_label(host)))
                    .collect::<Vec<_>>()
                    .join(" ");
                let visibility = if entry.repo.is_private {
                    "private"
                } else {
                    "public"
                };
                let haystack = format!(
                    "{} {} {host_names} {visibility}",
                    entry.repo.name_with_owner, entry.repo.description
                );
                if !matches_all_tokens(&haystack, &resolved.tokens) {
                    continue;
                }
                let slug = entry.repo.name_with_owner.trim().to_ascii_lowercase();
                slugs.push(slug.clone());
                rows.push(launcher_row(
                    format!("pal-draft-github-repo:{slug}"),
                    entry.repo.name_with_owner.clone(),
                    detail,
                ));
            }
            (rows, slugs)
        };

        let mut rows = Vec::new();
        match &resolved.effective_scope {
            ResolvedLauncherScope::All => {
                let folder_rows = build_folder_rows(None);
                if !folder_rows.is_empty() {
                    rows.push(PaletteRow::Header("Folders".into()));
                    rows.extend(folder_rows);
                }
                let (github_rows, _) = build_github_rows();
                if !github_rows.is_empty() {
                    rows.push(PaletteRow::Header("GitHub repositories".into()));
                    rows.extend(github_rows);
                }
                let create_rows =
                    self.draft_project_create_rows(&resolved.query, &all_choices, &connected_hosts);
                if !create_rows.is_empty() {
                    rows.push(PaletteRow::Header("Create or clone".into()));
                    rows.extend(create_rows);
                }
            }
            ResolvedLauncherScope::Hosts(target_hosts) => {
                let folder_rows = build_folder_rows(Some(target_hosts));
                if !folder_rows.is_empty() {
                    let header = if target_hosts.len() == 1 {
                        format!("{} folders", host_display_label(&target_hosts[0]))
                    } else {
                        "Folders".into()
                    };
                    rows.push(PaletteRow::Header(header));
                    rows.extend(folder_rows);
                }
                let create_rows =
                    self.draft_project_create_rows(&resolved.query, &all_choices, target_hosts);
                if !create_rows.is_empty() {
                    rows.push(PaletteRow::Header("Create or clone".into()));
                    rows.extend(create_rows);
                }
            }
            ResolvedLauncherScope::GitHub => {
                let (github_rows, shown_slugs) = build_github_rows();
                if !github_rows.is_empty() {
                    rows.push(PaletteRow::Header("GitHub repositories".into()));
                    rows.extend(github_rows);
                }
                let custom_slug = project::parse_clone_query(&resolved.query)
                    .and_then(|(url, _)| normalize_github_remote_slug(&url));
                let already_shown = custom_slug
                    .as_deref()
                    .is_some_and(|slug| shown_slugs.iter().any(|shown| shown == slug));
                if !already_shown {
                    let custom_clone_rows = self.draft_project_custom_clone_rows(
                        &resolved.query,
                        &all_choices,
                        &connected_hosts,
                    );
                    if !custom_clone_rows.is_empty() {
                        rows.push(PaletteRow::Header("Clone repository".into()));
                        rows.extend(custom_clone_rows);
                    }
                }
                if rows.is_empty() && resolved.query.is_empty() {
                    rows.push(launcher_row(
                        DRAFT_GITHUB_EMPTY_ROW_ID.into(),
                        "No GitHub repos cached yet — sign in with gh auth login on a host".into(),
                        String::new(),
                    ));
                }
            }
        }
        rows
    }

    pub(super) fn build_draft_clone_target_rows(
        &self,
        repo: &GitHubRepoSummary,
        query: &str,
    ) -> Vec<PaletteRow> {
        let connected_hosts = self.connected_project_hosts();
        let tokens = split_lower_tokens(query);
        let slug = repo.name_with_owner.trim().to_ascii_lowercase();
        let repo_name = github_repo_folder_name(repo);
        let clone_url = github_repo_clone_url(repo);

        let mut existing_hosts: Vec<String> = Vec::new();
        let mut open_rows = Vec::new();
        for host in &connected_hosts {
            let Some(remotes) = self.connection.host_project_remotes.get(host) else {
                continue;
            };
            for (path, remote_url) in remotes {
                if normalize_github_remote_slug(remote_url).as_deref() == Some(slug.as_str()) {
                    if !existing_hosts.contains(host) {
                        existing_hosts.push(host.clone());
                    }
                    let display = host_display_label(host);
                    let label = format!("Open existing on {display}");
                    let haystack = format!("{label} {host} {display} {path}");
                    if matches_all_tokens(&haystack, &tokens) {
                        let id = format!(
                            "pal-draft-clone-open:{}",
                            serde_json::to_string(&(host, path)).unwrap()
                        );
                        open_rows.push(launcher_row(id, label, path.clone()));
                    }
                }
            }
        }

        let mut clone_rows = Vec::new();
        for host in &connected_hosts {
            if existing_hosts.contains(host) {
                continue;
            }
            let display = host_display_label(host);
            let label = format!("Clone to {display}");
            let chord = format!("{display} · {}", self.project_target_label(host, repo_name));
            let haystack = format!("{label} {host} {display} {chord}");
            if matches_all_tokens(&haystack, &tokens) {
                let id = format!(
                    "pal-draft-clone-target:{}",
                    serde_json::to_string(&(host, repo_name, clone_url.as_str())).unwrap()
                );
                clone_rows.push(launcher_row(id, label, chord));
            }
        }

        let mut rows = Vec::new();
        if !open_rows.is_empty() {
            rows.push(PaletteRow::Header("Already cloned".into()));
            rows.extend(open_rows);
        }
        if !clone_rows.is_empty() {
            rows.push(PaletteRow::Header("Clone onto server".into()));
            rows.extend(clone_rows);
        }
        rows
    }

    pub(super) fn render_draft_launcher_scope_bar(
        &self,
        explicit_scope: &DraftLauncherScope,
        query: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let connected_hosts = self.connected_project_hosts();
        let resolved = resolve_draft_launcher_filter(explicit_scope, query, &connected_hosts);

        let scope_pill = |id: SharedString,
                          label: String,
                          active: bool,
                          target_scope: DraftLauncherScope,
                          cx: &mut Context<Self>| {
            div()
                .id(id)
                .role(Role::Button)
                .test_support()
                .flex_shrink_0()
                .whitespace_nowrap()
                .px_2p5()
                .py_0p5()
                .rounded(RADIUS_CHIP)
                .border_1()
                .border_color(if active {
                    theme::accent_blue()
                } else {
                    theme::border_subtle()
                })
                .bg(if active {
                    theme::bg_active_row()
                } else {
                    theme::chip_bg()
                })
                .text_xs()
                .when(active, |el| el.font_weight(FontWeight::SEMIBOLD))
                .text_color(if active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.set_draft_launcher_scope(target_scope.clone(), window, cx);
                }))
                .child(label.clone().test_text(label))
        };

        let mut bar = h_flex()
            .id("palette-scope-bar")
            .test_support()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .pl(px(PALETTE_LEAD_INSET))
            .pr_3()
            .py_2()
            .border_b_1()
            .border_color(theme::border_subtle())
            .child(scope_pill(
                SharedString::from("palette-scope-all"),
                "All".into(),
                resolved.effective_scope.is_all(),
                DraftLauncherScope::All,
                cx,
            ));

        for (idx, host) in connected_hosts.iter().enumerate() {
            let active = resolved.effective_scope.includes_host(host);
            bar = bar.child(scope_pill(
                SharedString::from(format!("palette-scope-host-{idx}")),
                host_display_label(host).to_string(),
                active,
                DraftLauncherScope::Host(host.clone()),
                cx,
            ));
        }

        bar.child(scope_pill(
            SharedString::from("palette-scope-github"),
            "GitHub".into(),
            resolved.effective_scope.is_github(),
            DraftLauncherScope::GitHub,
            cx,
        ))
    }

    fn render_launcher_pill<F>(
        id: &'static str,
        label: &'static str,
        active: bool,
        on_select: F,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<F>
    where
        F: Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    {
        div()
            .id(id)
            .role(Role::Button)
            .test_support()
            .flex_shrink_0()
            .whitespace_nowrap()
            .px_2p5()
            .py_0p5()
            .rounded(RADIUS_CHIP)
            .border_1()
            .border_color(if active {
                theme::accent_blue()
            } else {
                theme::border_subtle()
            })
            .bg(if active {
                theme::bg_active_row()
            } else {
                theme::bg_surface()
            })
            .text_xs()
            .when(active, |el| el.font_weight(FontWeight::SEMIBOLD))
            .text_color(if active {
                theme::text_primary()
            } else {
                theme::text_secondary()
            })
            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_select(this, window, cx);
            }))
            .child(label.to_string().test_text(label))
    }

    pub(super) fn render_draft_launcher_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current_agent = self
            .chat_state
            .draft_session
            .as_ref()
            .map_or(AgentKind::Claude, |draft| draft.agent);
        let mut pills = h_flex().flex_wrap().items_center().gap_1p5();
        for (agent, label, id) in LAUNCHER_HARNESSES {
            pills = pills.child(Self::render_launcher_pill(
                id,
                label,
                current_agent == agent,
                move |this, window, cx| this.select_draft_launcher_agent(agent, window, cx),
                cx,
            ));
        }
        let this_pc_connected = self
            .connected_project_hosts()
            .iter()
            .any(|host| host.eq_ignore_ascii_case("localhost"));
        if let Some(current) = self.draft_windows_shell().filter(|_| this_pc_connected) {
            for (shell, id) in LAUNCHER_WINDOWS_SHELLS {
                pills = pills.child(Self::render_launcher_pill(
                    id,
                    shell.id(),
                    current == shell,
                    move |this, window, cx| this.select_draft_windows_shell(shell, window, cx),
                    cx,
                ));
            }
        }

        h_flex()
            .id("palette-launcher-footer")
            .test_support()
            .justify_between()
            .items_center()
            .gap_2()
            .pl(px(PALETTE_LEAD_INSET))
            .pr_4()
            .py_2()
            .border_t_1()
            .border_color(theme::border_subtle())
            .bg(theme::chip_bg())
            .child(pills)
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child("Tab scope · Enter open · Esc"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    fn gh_repo(name: &str, desc: &str, private: bool, updated: Option<&str>) -> GitHubRepoSummary {
        GitHubRepoSummary {
            name_with_owner: name.into(),
            url: format!("https://github.com/{name}"),
            description: desc.into(),
            is_private: private,
            updated_at: updated.map(str::to_string),
        }
    }

    #[test]
    fn resolve_filter_smart_narrowing_handles_github_local_and_host_prefixes() {
        let connected = hosts(&["localhost", "contabo", "hetzner", "hetzner-inne"]);

        let gh = resolve_draft_launcher_filter(&DraftLauncherScope::All, "github", &connected);
        assert_eq!(gh.effective_scope, ResolvedLauncherScope::GitHub);
        assert_eq!(gh.query, "");
        assert!(gh.tokens.is_empty());

        let gh_query =
            resolve_draft_launcher_filter(&DraftLauncherScope::All, "gh postbox inbox", &connected);
        assert_eq!(gh_query.effective_scope, ResolvedLauncherScope::GitHub);
        assert_eq!(gh_query.query, "postbox inbox");
        assert_eq!(gh_query.tokens, vec!["postbox", "inbox"]);

        for raw in ["local", "pc", "localhost", "This PC", "this pc multibot"] {
            let res = resolve_draft_launcher_filter(&DraftLauncherScope::All, raw, &connected);
            assert_eq!(
                res.effective_scope,
                ResolvedLauncherScope::Hosts(vec!["localhost".into()]),
                "{raw}"
            );
            if raw.contains("multibot") {
                assert_eq!(res.query, "multibot");
            } else {
                assert_eq!(res.query, "");
            }
        }

        let hz = resolve_draft_launcher_filter(&DraftLauncherScope::All, "hetzner site", &connected);
        assert_eq!(
            hz.effective_scope,
            ResolvedLauncherScope::Hosts(vec!["hetzner".into(), "hetzner-inne".into()])
        );
        assert_eq!(hz.query, "site");

        let inne = resolve_draft_launcher_filter(&DraftLauncherScope::All, "inne quiz", &connected);
        assert_eq!(
            inne.effective_scope,
            ResolvedLauncherScope::Hosts(vec!["hetzner-inne".into()])
        );
        assert_eq!(inne.query, "quiz");

        let cont = resolve_draft_launcher_filter(&DraftLauncherScope::All, "contabo", &connected);
        assert_eq!(
            cont.effective_scope,
            ResolvedLauncherScope::Hosts(vec!["contabo".into()])
        );
        assert_eq!(cont.query, "");

        // Non-host queries and 1-char prefixes stay in All scope.
        let normal =
            resolve_draft_launcher_filter(&DraftLauncherScope::All, "multibot", &connected);
        assert_eq!(normal.effective_scope, ResolvedLauncherScope::All);
        assert_eq!(normal.query, "multibot");

        let short = resolve_draft_launcher_filter(&DraftLauncherScope::All, "c", &connected);
        assert_eq!(short.effective_scope, ResolvedLauncherScope::All);
        assert_eq!(short.query, "c");

        let lo = resolve_draft_launcher_filter(&DraftLauncherScope::All, "lo", &connected);
        assert_eq!(lo.effective_scope, ResolvedLauncherScope::All);
        assert_eq!(lo.query, "lo");

        // Explicit scope always wins over leading tokens.
        let explicit = resolve_draft_launcher_filter(
            &DraftLauncherScope::Host("contabo".into()),
            "github postbox",
            &connected,
        );
        assert_eq!(
            explicit.effective_scope,
            ResolvedLauncherScope::Hosts(vec!["contabo".into()])
        );
        assert_eq!(explicit.query, "github postbox");
        assert_eq!(explicit.tokens, vec!["github", "postbox"]);
    }

    #[test]
    fn resolve_filter_does_not_narrow_local_when_localhost_disconnected() {
        let connected = hosts(&["contabo", "hetzner"]);
        let res = resolve_draft_launcher_filter(&DraftLauncherScope::All, "local app", &connected);
        assert_eq!(res.effective_scope, ResolvedLauncherScope::All);
        assert_eq!(res.query, "local app");
    }

    #[test]
    fn cycle_launcher_scope_wraps_forward_and_backward() {
        let connected = hosts(&["localhost", "contabo"]);
        let s1 = cycle_launcher_scope(&DraftLauncherScope::All, &connected, false);
        assert_eq!(s1, DraftLauncherScope::Host("localhost".into()));
        let s2 = cycle_launcher_scope(&s1, &connected, false);
        assert_eq!(s2, DraftLauncherScope::Host("contabo".into()));
        let s3 = cycle_launcher_scope(&s2, &connected, false);
        assert_eq!(s3, DraftLauncherScope::GitHub);
        let s4 = cycle_launcher_scope(&s3, &connected, false);
        assert_eq!(s4, DraftLauncherScope::All);

        let rev = cycle_launcher_scope(&DraftLauncherScope::All, &connected, true);
        assert_eq!(rev, DraftLauncherScope::GitHub);
        let rev2 = cycle_launcher_scope(&rev, &connected, true);
        assert_eq!(rev2, DraftLauncherScope::Host("contabo".into()));
    }

    #[test]
    fn normalize_github_remote_slug_handles_https_ssh_and_rejects_others() {
        for raw in [
            "https://github.com/ValentinYeo/Postbox",
            "https://github.com/ValentinYeo/Postbox.git",
            "https://github.com/valentinyeo/postbox/",
            "https://token@github.com/valentinyeo/postbox.git",
            "git@github.com:ValentinYeo/Postbox",
            "git@github.com:valentinyeo/postbox.git",
            "ssh://git@github.com/valentinyeo/postbox",
            "ssh://git@github.com/valentinyeo/postbox.git",
            "ssh://git@github.com:22/valentinyeo/postbox.git",
        ] {
            assert_eq!(
                normalize_github_remote_slug(raw).as_deref(),
                Some("valentinyeo/postbox"),
                "{raw}"
            );
        }

        for rejected in [
            "",
            "https://gitlab.com/valentinyeo/postbox.git",
            "git@bitbucket.org:valentinyeo/postbox.git",
            "file:///tmp/postbox",
            "https://github.com/valentinyeo/postbox/issues",
            "https://github.com/valentinyeo/",
        ] {
            assert_eq!(normalize_github_remote_slug(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn merge_github_repos_deduplicates_keeps_newest_and_matches_remotes() {
        let connected = hosts(&["contabo", "localhost"]);
        let mut by_host = HashMap::new();
        by_host.insert(
            "contabo".into(),
            vec![
                gh_repo(
                    "valentinyeo/postbox",
                    "Old desc",
                    false,
                    Some("2026-10-01T00:00:00Z"),
                ),
                gh_repo(
                    "hypertask-ai/hypertask",
                    "Product workspace",
                    true,
                    Some("2026-12-01T00:00:00Z"),
                ),
            ],
        );
        by_host.insert(
            "localhost".into(),
            vec![gh_repo(
                "ValentinYeo/Postbox",
                "Fresh desc",
                false,
                Some("2026-12-15T00:00:00Z"),
            )],
        );

        let mut remotes = HashMap::new();
        remotes.insert(
            "contabo".into(),
            BTreeMap::from([(
                "/home/valentin/projects/postbox".into(),
                "https://github.com/valentinyeo/postbox.git".into(),
            )]),
        );
        remotes.insert(
            "localhost".into(),
            BTreeMap::from([(
                "C:\\projects\\postbox".into(),
                "git@github.com:ValentinYeo/Postbox.git".into(),
            )]),
        );

        let merged = merge_github_repos(&connected, &by_host, &remotes);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].repo.name_with_owner, "ValentinYeo/Postbox");
        assert_eq!(merged[0].repo.description, "Fresh desc");
        assert_eq!(
            merged[0].cloned_on,
            vec![
                ("contabo".into(), "/home/valentin/projects/postbox".into()),
                ("localhost".into(), "C:\\projects\\postbox".into()),
            ]
        );
        assert_eq!(
            format_github_repo_detail(&merged[0]),
            "On contabo, This PC · Fresh desc"
        );
        assert_eq!(merged[1].repo.name_with_owner, "hypertask-ai/hypertask");
        assert!(merged[1].cloned_on.is_empty());
        assert_eq!(
            format_github_repo_detail(&merged[1]),
            "Private · Clone… · Product workspace"
        );
    }
}
