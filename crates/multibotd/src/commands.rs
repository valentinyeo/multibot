use multibot_proto::{AgentKind, SlashCommandItem};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

mod builtins;
mod frontmatter;
use builtins::builtin_commands;
use frontmatter::*;

const MAX_FRONTMATTER_READ_BYTES: usize = 64 * 1024;
const MAX_DESCRIPTION_BYTES: usize = 200;
const MAX_ANCESTOR_DEPTH: usize = 16;
const MAX_JSON_READ_BYTES: u64 = 4 * 1024 * 1024;

// Precedence tiers. A higher value wins; project overrides user, user overrides
// plugin, and plugin overrides the hardcoded builtin list.
const PREC_BUILTIN: u16 = 10;
const PREC_PLUGIN: u16 = 15;
const PREC_USER: u16 = 20;
const PREC_PROJECT: u16 = 30;

/// Key: (trigger, lowercase name) -> (precedence, item)
type CommandMap = HashMap<(String, String), (u16, SlashCommandItem)>;

pub fn list_commands(home: &Path, agent: AgentKind, cwd: Option<&Path>) -> Vec<SlashCommandItem> {
    let mut map: CommandMap = HashMap::new();

    for item in builtin_commands(agent) {
        insert_with_precedence(&mut map, PREC_BUILTIN, item);
    }

    let ancestors = collect_ancestors(cwd, home);

    match agent {
        AgentKind::Shell => return Vec::new(),
        AgentKind::Claude => {
            scan_skills_dir(
                &home.join(".claude/skills"),
                "/",
                "",
                "user_skill",
                PREC_USER,
                &mut map,
            );
            scan_markdown_commands_dir(
                &home.join(".claude/commands"),
                "/",
                "",
                "user_command",
                PREC_USER,
                &mut map,
            );
            scan_claude_plugins(home, cwd, &mut map);
            for anc in &ancestors {
                scan_skills_dir(
                    &anc.join(".claude/skills"),
                    "/",
                    "",
                    "project_skill",
                    PREC_PROJECT,
                    &mut map,
                );
                scan_markdown_commands_dir(
                    &anc.join(".claude/commands"),
                    "/",
                    "",
                    "project_command",
                    PREC_PROJECT,
                    &mut map,
                );
            }
        }
        AgentKind::Codex => {
            scan_codex_plugins(home, &mut map);
            scan_markdown_commands_dir(
                &home.join(".codex/prompts"),
                "/",
                "prompts:",
                "user_prompt",
                PREC_USER,
                &mut map,
            );
            scan_skills_dir(
                &home.join(".agents/skills"),
                "$",
                "",
                "user_skill",
                PREC_USER,
                &mut map,
            );
            scan_skills_dir(
                &home.join(".codex/skills"),
                "$",
                "",
                "user_skill",
                PREC_USER,
                &mut map,
            );
            for anc in &ancestors {
                scan_skills_dir(
                    &anc.join(".agents/skills"),
                    "$",
                    "",
                    "project_skill",
                    PREC_PROJECT,
                    &mut map,
                );
            }
        }
        AgentKind::Pi => {
            for root in [home.join(".pi/agent/skills"), home.join(".agents/skills")] {
                scan_skills_dir(&root, "/", "", "user_skill", PREC_USER, &mut map);
            }
            scan_markdown_commands_dir(
                &home.join(".pi/agent/prompts"),
                "/",
                "",
                "user_prompt",
                PREC_USER,
                &mut map,
            );
            for anc in &ancestors {
                for root in [anc.join(".pi/skills"), anc.join(".agents/skills")] {
                    scan_skills_dir(&root, "/", "", "project_skill", PREC_PROJECT, &mut map);
                }
                scan_markdown_commands_dir(
                    &anc.join(".pi/prompts"),
                    "/",
                    "",
                    "project_prompt",
                    PREC_PROJECT,
                    &mut map,
                );
            }
        }
        AgentKind::Cursor => {}
        AgentKind::Antigravity => {
            for user_dir in [
                home.join(".gemini/config/skills"),
                home.join(".gemini/antigravity-cli/skills"),
                home.join(".agents/skills"),
                home.join(".gemini/skills"),
                home.join(".claude/skills"),
            ] {
                scan_skills_dir(&user_dir, "/", "", "user_skill", PREC_USER, &mut map);
            }
            scan_antigravity_plugins(home, &mut map);
            for anc in &ancestors {
                for proj_dir in [
                    anc.join(".agents/skills"),
                    anc.join(".agent/skills"),
                    anc.join(".claude/skills"),
                ] {
                    scan_skills_dir(&proj_dir, "/", "", "project_skill", PREC_PROJECT, &mut map);
                }
                scan_markdown_commands_dir(
                    &anc.join(".claude/commands"),
                    "/",
                    "",
                    "project_command",
                    PREC_PROJECT,
                    &mut map,
                );
            }
        }
    }

    let mut items: Vec<SlashCommandItem> = map.into_values().map(|(_, item)| item).collect();
    items.sort_by(|a, b| {
        a.opens_in_terminal
            .cmp(&b.opens_in_terminal)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.trigger.cmp(&b.trigger))
    });
    items
}

fn insert_with_precedence(map: &mut CommandMap, prec: u16, item: SlashCommandItem) {
    let key = (item.trigger.clone(), item.name.to_ascii_lowercase());
    match map.get(&key) {
        Some((existing_prec, _)) if *existing_prec >= prec => {}
        _ => {
            map.insert(key, (prec, item));
        }
    }
}

fn collect_ancestors(cwd: Option<&Path>, home: &Path) -> Vec<PathBuf> {
    let Some(start) = cwd.filter(|p| p.is_dir()) else {
        return Vec::new();
    };
    let canon_home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let mut cur = std::fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let mut out = Vec::new();
    for _ in 0..MAX_ANCESTOR_DEPTH {
        if cur == canon_home {
            break;
        }
        out.push(cur.clone());
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        cur = parent.to_path_buf();
    }
    // Nearest directory last -> wait: we want nearest directory to win!
    // Since `insert_with_precedence` keeps the first entry at equal precedence (`>=`),
    // keeping `out` ordered nearest-first means the closest ancestor wins!
    out
}

fn scan_codex_plugins(home: &Path, map: &mut CommandMap) {
    let Ok(file) = File::open(home.join(".codex/config.toml")) else {
        return;
    };
    let mut config = String::new();
    if file
        .take(MAX_JSON_READ_BYTES)
        .read_to_string(&mut config)
        .is_err()
    {
        return;
    }
    let mut plugins = HashMap::new();
    let mut section = None;
    for line in config.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            section = line
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .and_then(|s| s.trim().strip_prefix("plugins."))
                .map(|s| s.trim().trim_matches(['\"', '\'']))
                .and_then(|s| s.split_once('@'))
                .filter(|(plugin, market)| {
                    [*plugin, *market].iter().all(|s| {
                        !s.is_empty()
                            && *s != "."
                            && *s != ".."
                            && s.chars()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                    })
                })
                .map(|(plugin, market)| (plugin.to_string(), market.to_string()));
        } else if let Some((key, value)) = line.split_once('=')
            && key.trim() == "enabled"
            && let Some(section) = &section
        {
            plugins.insert(section.clone(), value.trim() == "true");
        }
    }
    for ((plugin, marketplace), enabled) in plugins {
        if !enabled {
            continue;
        }
        let root = home
            .join(".codex/plugins/cache")
            .join(marketplace)
            .join(&plugin);
        let latest = subdirs(&root).into_iter().max_by(|a, b| {
            compare_codex_plugin_versions(
                a.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                b.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            )
        });
        if let Some(version) = latest {
            // Codex invokes skills with `$`; its slash picker also includes these entries.
            for prefix in [String::new(), format!("{plugin}:")] {
                scan_skills_dir(
                    &version.join("skills"),
                    "$",
                    &prefix,
                    "plugin_skill",
                    PREC_PLUGIN,
                    map,
                );
            }
        }
    }
}

fn compare_codex_plugin_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(version: &str) -> Option<(Vec<u64>, Option<&str>)> {
        let version = version
            .strip_prefix('v')
            .unwrap_or(version)
            .split('+')
            .next()?;
        let (core, prerelease) = version
            .split_once('-')
            .map_or((version, None), |(c, p)| (c, Some(p)));
        let core = core
            .split('.')
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        Some((core, prerelease))
    }
    match (parts(a), parts(b)) {
        (Some((a_core, a_pre)), Some((b_core, b_pre))) => a_core
            .cmp(&b_core)
            .then_with(|| match (a_pre, b_pre) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => {
                    let mut a = a.split('.');
                    let mut b = b.split('.');
                    loop {
                        let order = match (a.next(), b.next()) {
                            (Some(a), Some(b)) => match (a.parse::<u64>(), b.parse::<u64>()) {
                                (Ok(a), Ok(b)) => a.cmp(&b),
                                (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                                (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                                _ => a.cmp(b),
                            },
                            (a, b) => return a.cmp(&b),
                        };
                        if !order.is_eq() {
                            return order;
                        }
                    }
                }
            })
            .then_with(|| a.cmp(b)),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

/// Skills and commands shipped inside installed Antigravity plugins, for example
/// `~/.gemini/config/plugins/pstack/skills/poteto-mode/SKILL.md`, plus the
/// builtin skill tree the CLI installs for itself.
fn scan_antigravity_plugins(home: &Path, map: &mut CommandMap) {
    for plugin_dir in subdirs(&home.join(".gemini/config/plugins")) {
        scan_skills_dir(
            &plugin_dir.join("skills"),
            "/",
            "",
            "plugin_skill",
            PREC_PLUGIN,
            map,
        );
        scan_markdown_commands_dir(
            &plugin_dir.join("commands"),
            "/",
            "",
            "plugin_command",
            PREC_PLUGIN,
            map,
        );
    }
    scan_skills_dir(
        &home.join(".gemini/antigravity-cli/builtin/skills"),
        "/",
        "",
        "plugin_skill",
        PREC_PLUGIN,
        map,
    );
}

/// Skills and commands from Claude plugins the user enabled in
/// `~/.claude/settings.json`, resolved through
/// `~/.claude/plugins/installed_plugins.json`. Claude exposes plugin entries as
/// `<plugin>:<name>`, so each scan is namespaced by the plugin name.
fn scan_claude_plugins(home: &Path, cwd: Option<&Path>, map: &mut CommandMap) {
    let settings = read_json_file(&home.join(".claude/settings.json"));
    let Some(enabled) = settings
        .as_ref()
        .and_then(|v| v.get("enabledPlugins"))
        .and_then(|v| v.as_object())
    else {
        return;
    };
    let installed_path = home.join(".claude/plugins/installed_plugins.json");
    let Some(installed) = read_json_file(&installed_path) else {
        return;
    };
    let plugins = installed.get("plugins").unwrap_or(&installed);
    let Some(plugins) = plugins.as_object() else {
        return;
    };

    for (key, records) in plugins {
        if enabled.get(key).and_then(|v| v.as_bool()) != Some(true) {
            continue;
        }
        let Some(install_path) = plugin_install_path(records, cwd) else {
            continue;
        };
        let plugin_name = key.split('@').next().unwrap_or(key);
        let prefix = format!("{plugin_name}:");
        scan_skills_dir(
            &install_path.join("skills"),
            "/",
            &prefix,
            "plugin_skill",
            PREC_PLUGIN,
            map,
        );
        scan_markdown_commands_dir(
            &install_path.join("commands"),
            "/",
            &prefix,
            "plugin_command",
            PREC_PLUGIN,
            map,
        );
    }
}

/// Pick the newest installed record whose `installPath` exists and whose scope
/// applies here. `local` records only apply inside their own project.
fn plugin_install_path(records: &serde_json::Value, cwd: Option<&Path>) -> Option<PathBuf> {
    let records: Vec<&serde_json::Value> = match records {
        serde_json::Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    for record in records.iter().rev() {
        let Some(raw_path) = record.get("installPath").and_then(|v| v.as_str()) else {
            continue;
        };
        let install_path = PathBuf::from(raw_path);
        if !install_path.is_dir() {
            continue;
        }
        let scope = record.get("scope").and_then(|v| v.as_str()).unwrap_or("");
        if scope.eq_ignore_ascii_case("local") {
            let Some(project) = record.get("projectPath").and_then(|v| v.as_str()) else {
                continue;
            };
            if !path_is_self_or_ancestor(cwd, project) {
                continue;
            }
        }
        return Some(install_path);
    }
    None
}

fn path_is_self_or_ancestor(cwd: Option<&Path>, ancestor: &str) -> bool {
    let Some(cwd) = cwd else {
        return false;
    };
    let target = canonical_or_original(Path::new(ancestor));
    let mut cur = canonical_or_original(cwd);
    loop {
        if cur == target {
            return true;
        }
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent.to_path_buf(),
            _ => return false,
        }
    }
}

fn canonical_or_original(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn subdirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    out.sort();
    out
}

fn read_json_file(path: &Path) -> Option<serde_json::Value> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_JSON_READ_BYTES).read_to_end(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn scan_skills_dir(
    root: &Path,
    trigger: &str,
    prefix: &str,
    source: &str,
    prec: u16,
    map: &mut CommandMap,
) {
    if !root.is_dir() {
        return;
    }
    for entry in WalkDir::new(root)
        .max_depth(4)
        .follow_links(true)
        .into_iter()
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let is_skill_md = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"));
        if !is_skill_md {
            continue;
        }
        let Some(content) = read_limited_utf8(path) else {
            continue;
        };
        let fm = parse_frontmatter(&content);
        if fm
            .user_invocable
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("false"))
        {
            continue;
        }
        let raw_name = fm.name.or_else(|| {
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .map(String::from)
        });
        let Some(name) = raw_name.and_then(|n| clean_cmd_name(&format!("{prefix}{n}"))) else {
            continue;
        };
        let description = fm
            .description
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| first_body_line(&fm.body));

        insert_with_precedence(
            map,
            prec,
            SlashCommandItem {
                name,
                description: cap_utf8_bytes(&description, MAX_DESCRIPTION_BYTES),
                trigger: trigger.to_string(),
                source: source.to_string(),
                opens_in_terminal: false,
            },
        );
    }
}

fn scan_markdown_commands_dir(
    root: &Path,
    trigger: &str,
    prefix: &str,
    source: &str,
    prec: u16,
    map: &mut CommandMap,
) {
    if !root.is_dir() {
        return;
    }
    for entry in WalkDir::new(root)
        .max_depth(4)
        .follow_links(true)
        .into_iter()
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let Some(content) = read_limited_utf8(path) else {
            continue;
        };
        let fm = parse_frontmatter(&content);
        if fm
            .user_invocable
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("false"))
        {
            continue;
        }
        let rel_no_ext = rel.with_extension("");
        let derived = rel_no_ext
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .collect::<Vec<_>>()
            .join(":");
        let combined = format!("{prefix}{derived}");
        let Some(name) = clean_cmd_name(&combined) else {
            continue;
        };
        let description = fm
            .description
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| first_body_line(&fm.body));

        insert_with_precedence(
            map,
            prec,
            SlashCommandItem {
                name,
                description: cap_utf8_bytes(&description, MAX_DESCRIPTION_BYTES),
                trigger: trigger.to_string(),
                source: source.to_string(),
                opens_in_terminal: false,
            },
        );
    }
}

fn read_limited_utf8(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_FRONTMATTER_READ_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
