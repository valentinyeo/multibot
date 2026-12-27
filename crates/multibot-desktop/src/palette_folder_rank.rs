//! Order of the folder rows in the `Ctrl+T` launcher: the active workspace's folders first,
//! then the folders with the most live chats, and "No project" last.
use super::launcher::host_display_label;
use super::project::folder_leaf;
use multibot_core::workspaces::{SessionInput, Workspace, WorkspaceStore, normalize_folder_path};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// A connected host with one of its folders, or with `None` for "No project".
pub(super) type FolderChoice = (String, Option<String>);

pub(super) const NO_PROJECT_LABEL: &str = "No project";

/// Live state the order depends on.
pub(super) struct FolderSignals<'a> {
    pub(super) store: &'a WorkspaceStore,
    pub(super) active_workspace_id: &'a str,
    pub(super) sessions: &'a [SessionInput<'a>],
    /// Host and folder of the open draft, which it took from the chat it was started in.
    pub(super) current_host: &'a str,
    pub(super) current_cwd: Option<&'a str>,
}

#[derive(Clone, Copy, Default)]
struct Usage {
    sessions: usize,
    last_activity_ms: i64,
}

impl Usage {
    fn record(&mut self, activity_ms: i64) {
        self.sessions += 1;
        self.last_activity_ms = self.last_activity_ms.max(activity_ms);
    }
}

/// `(host, normalized path)`, so `/repo` and `/repo/` count as one folder.
type FolderKey = (String, String);

/// Sort key of one row. Variants are the tiers and fields are the tie-breaks, both in order.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum ChoiceRank {
    Workspace {
        workspace_sessions: Reverse<usize>,
        exact_rule: Reverse<bool>,
        current: Reverse<bool>,
        name: Reverse<NameMatch>,
        workspace_activity_ms: Reverse<i64>,
        sessions: Reverse<usize>,
        place: [String; 3],
    },
    HomeHost {
        sessions: Reverse<usize>,
        activity_ms: Reverse<i64>,
        current: Reverse<bool>,
        place: [String; 3],
    },
    OtherHost {
        sessions: Reverse<usize>,
        activity_ms: Reverse<i64>,
        place: [String; 3],
    },
    NoProject {
        home_host: Reverse<bool>,
        current_host: Reverse<bool>,
        host_sessions: Reverse<usize>,
        host_label: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum NameMatch {
    None,
    Prefix,
    Exact,
}

/// Compares a workspace name with a folder name, ignoring case and separators. A prefix must
/// end where a word ends: `Hypertask` matches `hypertask-mobile`, `Inne` not `inner`.
pub(super) fn name_match(workspace_name: &str, leaf: &str) -> NameMatch {
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let name = words(workspace_name).concat();
    let leaf_words = words(leaf);
    if name.is_empty() {
        return NameMatch::None;
    }
    if leaf_words.concat() == name {
        return NameMatch::Exact;
    }
    if (1..leaf_words.len()).any(|count| leaf_words[..count].concat() == name) {
        return NameMatch::Prefix;
    }
    NameMatch::None
}

/// How well a row matches the typed query, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum TextMatch {
    Exact,
    LeafPrefix,
    InLeaf,
    Elsewhere,
}

/// Grades a row that already contains every query token.
pub(super) fn text_match(cwd: Option<&str>, tokens: &[String]) -> TextMatch {
    let query = tokens.join(" ");
    let Some(cwd) = cwd else {
        // One word such as "no" or "project" may be part of a folder name, so it is not enough
        // to lift this row above the folders.
        return if tokens.len() > 1 && NO_PROJECT_LABEL.to_lowercase().starts_with(&query) {
            TextMatch::Exact
        } else {
            TextMatch::Elsewhere
        };
    };
    let leaf = folder_leaf(cwd).to_lowercase();
    let is_full_path = || {
        normalize_folder_path(&query)
            .is_some_and(|typed| normalize_folder_path(&cwd.to_lowercase()) == Some(typed))
    };
    if leaf == query || is_full_path() {
        TextMatch::Exact
    } else if leaf.starts_with(&query) {
        TextMatch::LeafPrefix
    } else if tokens.iter().all(|token| leaf.contains(token.as_str())) {
        TextMatch::InLeaf
    } else {
        TextMatch::Elsewhere
    }
}

pub(super) fn rank_folder_choices(choices: &mut [FolderChoice], signals: &FolderSignals<'_>) {
    let ranker = FolderRanker::new(signals);
    choices.sort_by_cached_key(|(host, cwd)| ranker.rank(host, cwd.as_deref()));
}

struct FolderRanker<'a> {
    store: &'a WorkspaceStore,
    /// `None` in `All`, `Favorites` and `General`, which hold no folders of their own.
    workspace: Option<&'a Workspace>,
    workspace_usage: HashMap<FolderKey, Usage>,
    usage: HashMap<FolderKey, Usage>,
    host_sessions: HashMap<String, usize>,
    /// Hosts the active workspace uses, or the draft's host when it uses none.
    home_hosts: HashSet<String>,
    current_host: &'a str,
    current_path: Option<String>,
}

impl<'a> FolderRanker<'a> {
    fn new(signals: &FolderSignals<'a>) -> Self {
        let store = signals.store;
        let workspace = store
            .workspace_by_id(signals.active_workspace_id)
            .filter(|workspace| store.is_real_workspace_id(&workspace.id));
        let mut workspace_usage: HashMap<FolderKey, Usage> = HashMap::new();
        let mut usage: HashMap<FolderKey, Usage> = HashMap::new();
        let mut host_sessions: HashMap<String, usize> = HashMap::new();
        let mut home_hosts: HashSet<String> = workspace
            .into_iter()
            .flat_map(|workspace| &workspace.folders)
            .filter_map(|rule| rule.host.clone())
            .collect();

        for input in signals.sessions {
            let summary = input.summary;
            if summary.archived {
                continue;
            }
            *host_sessions.entry(input.host.to_string()).or_default() += 1;
            let in_workspace = workspace
                .is_some_and(|workspace| store.effective_workspace_id(&input.key) == workspace.id);
            if in_workspace {
                home_hosts.insert(input.host.to_string());
            }
            if summary.cwd_exists == Some(false) {
                continue;
            }
            let Some(path) = summary.cwd.as_deref().and_then(normalize_folder_path) else {
                continue;
            };
            let key = (input.host.to_string(), path);
            let activity_ms = summary.last_assistant_ms.unwrap_or(summary.updated_at_ms);
            if in_workspace {
                workspace_usage
                    .entry(key.clone())
                    .or_default()
                    .record(activity_ms);
            }
            usage.entry(key).or_default().record(activity_ms);
        }
        if home_hosts.is_empty() {
            home_hosts.insert(signals.current_host.to_string());
        }
        Self {
            store,
            workspace,
            workspace_usage,
            usage,
            host_sessions,
            home_hosts,
            current_host: signals.current_host,
            current_path: signals.current_cwd.and_then(normalize_folder_path),
        }
    }

    fn rank(&self, host: &str, cwd: Option<&str>) -> ChoiceRank {
        let home_host = self.home_hosts.contains(host);
        let host_label = host_display_label(host).to_lowercase();
        let Some(cwd) = cwd else {
            return ChoiceRank::NoProject {
                home_host: Reverse(home_host),
                current_host: Reverse(host == self.current_host),
                host_sessions: Reverse(self.host_sessions.get(host).copied().unwrap_or_default()),
                host_label,
            };
        };
        let path = normalize_folder_path(cwd).unwrap_or_else(|| cwd.to_string());
        let key = (host.to_string(), path);
        let path = key.1.as_str();
        let leaf = folder_leaf(path).to_lowercase();
        let lower_path = path.to_lowercase();
        let usage = self.usage.get(&key).copied().unwrap_or_default();
        let current =
            Reverse(host == self.current_host && self.current_path.as_deref() == Some(path));

        if let Some(workspace) = self.workspace {
            let in_workspace = self.workspace_usage.get(&key).copied().unwrap_or_default();
            let exact_rule = workspace.folders.iter().any(|rule| {
                rule.host.as_deref().is_none_or(|rule_host| rule_host == host)
                    && normalize_folder_path(&rule.path).as_deref() == Some(path)
            });
            // Subfolders follow the routing of new chats, where the deepest rule wins.
            let has_rule = exact_rule
                || self.store.match_folder_workspace(host, path).as_deref()
                    == Some(workspace.id.as_str());
            let name = name_match(&workspace.name, &leaf);
            if in_workspace.sessions > 0 || has_rule || name != NameMatch::None {
                return ChoiceRank::Workspace {
                    workspace_sessions: Reverse(in_workspace.sessions),
                    exact_rule: Reverse(exact_rule),
                    current,
                    name: Reverse(name),
                    workspace_activity_ms: Reverse(in_workspace.last_activity_ms),
                    sessions: Reverse(usage.sessions),
                    place: [leaf, lower_path, host_label],
                };
            }
        }
        if home_host {
            ChoiceRank::HomeHost {
                sessions: Reverse(usage.sessions),
                activity_ms: Reverse(usage.last_activity_ms),
                current,
                place: [leaf, lower_path, host_label],
            }
        } else {
            ChoiceRank::OtherHost {
                sessions: Reverse(usage.sessions),
                activity_ms: Reverse(usage.last_activity_ms),
                place: [host_label, leaf, lower_path],
            }
        }
    }
}
