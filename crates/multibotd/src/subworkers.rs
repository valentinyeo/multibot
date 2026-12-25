use crate::providers::MetadataStore;
use multibot_proto::{AgentKind, SessionSummary, SubworkerInfo};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone)]
pub(crate) struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub cmdline: String,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub started_at_ms: Option<i64>,
}

#[cfg(any(target_os = "linux", test))]
fn parse_multibot_session_id_from_environ(raw: &[u8]) -> Option<String> {
    raw.split(|byte| *byte == 0).find_map(|entry| {
        let value = std::str::from_utf8(entry.strip_prefix(b"MULTIBOT_SESSION_ID=")?).ok()?;
        (!value.is_empty() && value.chars().count() <= 128 && !value.chars().any(char::is_control))
            .then(|| value.to_owned())
    })
}

#[cfg(target_os = "linux")]
fn parse_stat(stat: &str, boot_ms: Option<i64>, ticks: i64) -> Option<(u32, Option<i64>)> {
    // comm can contain spaces and closing parentheses; fields after its final ')' are stable.
    let fields: Vec<_> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ppid = fields.get(1)?.parse().ok()?;
    let started = fields.get(19)?.parse::<i64>().ok()?;
    Some((
        ppid,
        boot_ms.and_then(|boot| boot.checked_add(started.checked_mul(1000)? / ticks)),
    ))
}

#[cfg(target_os = "linux")]
pub(crate) fn read_proc_snapshot() -> Vec<ProcInfo> {
    use std::fs;
    use std::io::{BufRead, BufReader, Read};
    unsafe extern "C" {
        fn sysconf(name: std::ffi::c_int) -> std::ffi::c_long;
    }
    // Linux's _SC_CLK_TCK is 2. No child process or per-process status reads.
    let ticks = unsafe { sysconf(2) } as i64;
    let ticks = if ticks > 0 { ticks } else { 100 };
    let boot_ms = fs::File::open("/proc/stat").ok().and_then(|file| {
        BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .find_map(|line| {
                line.strip_prefix("btime ")?
                    .trim()
                    .parse::<i64>()
                    .ok()?
                    .checked_mul(1000)
            })
    });
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let path = entry.path();
            let (ppid, started_at_ms) =
                parse_stat(&fs::read_to_string(path.join("stat")).ok()?, boot_ms, ticks)?;
            // Only argv's leading flags are needed; prompts can be megabytes long.
            let mut command = Vec::new();
            fs::File::open(path.join("cmdline"))
                .ok()?
                .take(4096)
                .read_to_end(&mut command)
                .ok()?;
            let cmdline = String::from_utf8_lossy(&command).into_owned();
            if cmdline.is_empty() {
                return None;
            }
            let argv = args(&cmdline);
            let exe = executable(&argv);
            // Antigravity runs its commands in transient systemd scopes, so a worker's only link
            // to its chat is the inherited variable. Launchers carry it too.
            let session_id = if (runtime(exe).is_some()
                || launcher(exe, &argv)
                || shell_wrapper(exe))
                && owner_id(&argv).is_none()
            {
                fs::File::open(path.join("environ")).ok().and_then(|file| {
                    let mut raw = Vec::new();
                    file.take(64 * 1024).read_to_end(&mut raw).ok()?;
                    parse_multibot_session_id_from_environ(&raw)
                })
            } else {
                None
            };
            let cwd = fs::read_link(path.join("cwd"))
                .ok()
                .map(|p| p.to_string_lossy().into_owned());
            Some(ProcInfo {
                pid,
                ppid,
                cmdline,
                session_id,
                cwd,
                started_at_ms,
            })
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn read_proc_snapshot() -> Vec<ProcInfo> {
    Vec::new()
}

fn args(command: &str) -> Vec<&str> {
    if command.contains('\0') {
        command.split('\0').filter(|s| !s.is_empty()).collect()
    } else {
        command.split_whitespace().collect()
    }
}

fn basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
}

fn executable<'a>(args: &[&'a str]) -> &'a str {
    let first = args.first().map_or("", |s| basename(s));
    if matches!(
        first,
        "node" | "nodejs" | "python" | "python3" | "uv" | "bun"
    ) {
        let Some(script) = args.iter().skip(1).find(|s| !s.starts_with('-')) else {
            return first;
        };
        let name = basename(script);
        if matches!(name, "cli.js" | "index.js") {
            for (package, binary) in [
                ("/claude-code/", "claude"),
                ("/codex/", "codex"),
                ("/pi-coding-agent/", "pi"),
                ("/cursor-agent/", "cursor-agent"),
                ("/opencode/", "opencode"),
            ] {
                if script.contains(package) {
                    return binary;
                }
            }
        }
        name
    } else {
        first
    }
}

fn flag<'a>(args: &[&'a str], name: &str) -> Option<&'a str> {
    args.iter()
        .enumerate()
        .find_map(|(i, arg)| {
            arg.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('='))
                .or_else(|| (*arg == name).then(|| args.get(i + 1).copied()).flatten())
        })
        .filter(|s| !s.is_empty())
}

fn runtime(exe: &str) -> Option<&str> {
    match exe {
        "claude" | "codex" | "agy" | "pi" | "hax" | "opencode" => Some(exe),
        "claude.js" => Some("claude"),
        "codex.js" => Some("codex"),
        "cursor-agent" => Some("cursor"),
        _ => None,
    }
}

fn launcher(exe: &str, args: &[&str]) -> bool {
    (exe == "lease" && args.contains(&"run"))
        || (exe == "plan-pick" && args.contains(&"--run"))
        || exe == "token-ladder"
}

/// Shells and process wrappers that can sit between a chat and a detached worker.
fn shell_wrapper(exe: &str) -> bool {
    matches!(
        exe,
        "sh" | "bash"
            | "dash"
            | "zsh"
            | "fish"
            | "timeout"
            | "setsid"
            | "systemd-run"
            | "env"
            | "nohup"
            | "nice"
    ) || exe.ends_with(".sh")
}

fn owner_id<'a>(args: &[&'a str]) -> Option<&'a str> {
    match executable(args) {
        "reader.py" => args
            .iter()
            .position(|s| *s == "--agent-host")
            .and_then(|i| args.get(i + 2).copied()),
        "agy" => flag(args, "--conversation").or_else(|| flag(args, "--resume")),
        "claude" | "claude.js" => flag(args, "--resume").or_else(|| flag(args, "--session-id")),
        "codex" | "codex.js" => args
            .iter()
            .position(|s| *s == "resume")
            .and_then(|i| args.get(i + 1).copied())
            .filter(|s| !s.starts_with('-')),
        _ => None,
    }
}

/// The chat process multibotd hosts for a new Antigravity chat, before argv names a
/// conversation. Its only link to the chat is the inherited `MULTIBOT_SESSION_ID`.
fn hosted_agy(argv: &[&str]) -> bool {
    executable(argv) == "agy"
        && (flag(argv, "--input-format") == Some("stream-json")
            || argv.iter().any(|arg| arg.starts_with("--print="))
            || argv.get(1).copied() == Some("acp"))
}

fn launcher_pids(snapshot: &[ProcInfo]) -> HashSet<u32> {
    snapshot
        .iter()
        .filter(|p| {
            let argv = args(&p.cmdline);
            launcher(executable(&argv), &argv)
        })
        .map(|p| p.pid)
        .collect()
}

/// Counts as a word character at a ticket key boundary, as the Unicode `\w` class did.
fn word_char(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// First `[A-Z][A-Z0-9]+-[0-9]+` key bounded by non-word characters.
///
/// A plain ASCII scan, so listing sessions never compiles Unicode tables for `\b`.
pub(crate) fn ticket(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut cursor = 0;
    while let Some(offset) = bytes[cursor..].iter().position(|byte| byte.is_ascii_uppercase()) {
        let start = cursor + offset;
        cursor = start + 1;
        if start > 0 && text[..start].chars().next_back().is_some_and(word_char) {
            continue;
        }
        let mut end = start + 1;
        while end < bytes.len()
            && (bytes[end].is_ascii_uppercase() || bytes[end].is_ascii_digit())
        {
            end += 1;
        }
        // The key needs one more `[A-Z0-9]` after its first letter, then a `-`.
        if end < start + 2 || bytes.get(end) != Some(&b'-') {
            continue;
        }
        let digits = end + 1;
        let mut key_end = digits;
        while key_end < bytes.len() && bytes[key_end].is_ascii_digit() {
            key_end += 1;
        }
        if key_end == digits {
            continue;
        }
        if text[key_end..].chars().next().is_none_or(|c| !word_char(c)) {
            return Some(text[start..key_end].to_string());
        }
    }
    None
}

fn telemetry_value_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | ':' | '+' | '-' | '_')
}

/// Lowercase worktree directory names such as `htpr-10559-mytasks-view-actions-hook`.
fn worktree_ticket(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if !bytes[cursor].is_ascii_alphabetic() {
            cursor += 1;
            continue;
        }
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_alphabetic() {
            cursor += 1;
        }
        let prefix = &path[start..cursor];
        let bounded_start = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let excluded = ["utf", "sha", "x86", "arm", "node", "http", "https", "v"]
            .into_iter()
            .any(|name| prefix.eq_ignore_ascii_case(name));
        if !bounded_start
            || !(2..=12).contains(&prefix.len())
            || excluded
            || bytes.get(cursor) != Some(&b'-')
        {
            continue;
        }
        let digits_start = cursor + 1;
        let mut digits_end = digits_start;
        while digits_end < bytes.len() && bytes[digits_end].is_ascii_digit() {
            digits_end += 1;
        }
        if digits_end == digits_start {
            continue;
        }
        if digits_end < bytes.len() && bytes[digits_end].is_ascii_alphanumeric() {
            cursor = digits_end;
            continue;
        }
        return Some(format!(
            "{}-{}",
            prefix.to_ascii_uppercase(),
            &path[digits_start..digits_end]
        ));
    }
    None
}

fn flag_in_text(text: &str, name: &str) -> Option<String> {
    let mut rest = text;
    while let Some(index) = rest.find(name) {
        let tail = &rest[index + name.len()..];
        let before = rest[..index].chars().next_back();
        let at_token_boundary = before.is_none_or(|c| {
            c == '\0' || c.is_whitespace() || matches!(c, ';' | '{' | '"' | '\'' | '(')
        });
        if at_token_boundary {
            let after = if let Some(after) = tail.strip_prefix('=') {
                Some(after)
            } else if tail.starts_with(char::is_whitespace) {
                Some(tail)
            } else {
                None
            };
            if let Some(after) = after {
                let candidate = after.trim_start().trim_start_matches(['"', '\'']);
                let end = candidate
                    .find(|c: char| !telemetry_value_char(c))
                    .unwrap_or(candidate.len());
                if end > 0 {
                    return Some(candidate[..end].to_string());
                }
            }
        }
        rest = tail;
    }
    None
}

fn author_model_in_text(text: &str) -> Option<String> {
    const MARKER: &str = "PLAN_PICK_AUTHOR_MODEL=";
    let mut rest = text;
    while let Some(index) = rest.find(MARKER) {
        let tail = &rest[index + MARKER.len()..];
        let before = rest[..index].chars().next_back();
        if before.is_none_or(|c| !word_char(c)) {
            let end = tail
                .find(|c: char| !telemetry_value_char(c))
                .unwrap_or(tail.len());
            if end > 0 {
                return Some(tail[..end].to_string());
            }
        }
        rest = tail;
    }
    None
}

struct ProcessTree<'a> {
    processes: HashMap<u32, &'a ProcInfo>,
    children: HashMap<u32, Vec<u32>>,
}

impl<'a> ProcessTree<'a> {
    fn new(snapshot: &'a [ProcInfo]) -> Self {
        let processes = snapshot.iter().map(|p| (p.pid, p)).collect();
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for p in snapshot {
            children.entry(p.ppid).or_default().push(p.pid);
        }
        for pids in children.values_mut() {
            pids.sort_unstable();
        }
        Self {
            processes,
            children,
        }
    }

    fn primary(&self, owner: u32) -> u32 {
        let mut stack = vec![owner];
        let mut seen = HashSet::new();
        while let Some(pid) = stack.pop() {
            if !seen.insert(pid) {
                continue;
            }
            let Some(p) = self.processes.get(&pid) else {
                continue;
            };
            let argv = args(&p.cmdline);
            let exe = executable(&argv);
            if runtime(exe).is_some() {
                return pid;
            }
            if launcher(exe, &argv) {
                continue;
            }
            stack.extend(self.children.get(&pid).into_iter().flatten().rev().copied());
        }
        owner
    }

    fn workers(&self, owner: u32) -> Vec<SubworkerInfo> {
        let primary = self.primary(owner);
        let mut primary_pids = HashSet::from([owner, primary]);
        let mut current = primary;
        while let Some(children) = self.children.get(&current) {
            if children.len() != 1 {
                break;
            }
            let child = children[0];
            let parent_runtime = self
                .processes
                .get(&current)
                .and_then(|p| runtime(executable(&args(&p.cmdline))));
            let child_runtime = self
                .processes
                .get(&child)
                .and_then(|p| runtime(executable(&args(&p.cmdline))));
            let parent_is_wrapper = self.processes.get(&current).is_some_and(|p| {
                matches!(
                    args(&p.cmdline).first().map(|s| basename(s)),
                    Some("node" | "nodejs" | "bun" | "python" | "python3")
                )
            });
            if !parent_is_wrapper
                || parent_runtime.is_none()
                || parent_runtime != child_runtime
                || !primary_pids.insert(child)
            {
                break;
            }
            current = child;
        }
        self.collect(owner, &primary_pids)
    }

    /// The chains hanging off a worker that is no PID descendant of its chat.
    ///
    /// Antigravity starts commands in transient systemd scopes, so the root has no owning
    /// process above it. Nothing is a primary PID, so the root opens its own chain and
    /// `plan-pick --run -> bash -> pi` collapses into one worker.
    fn workers_from_detached_root(&self, root_pid: u32) -> Vec<SubworkerInfo> {
        self.collect(root_pid, &HashSet::new())
    }

    /// Every strict ancestor of one of `pids` in the snapshot.
    fn ancestor_pids(&self, pids: &[u32]) -> HashSet<u32> {
        let mut ancestors = HashSet::new();
        for pid in pids {
            let mut current = *pid;
            for _ in 0..4096 {
                let Some(p) = self.processes.get(&current) else {
                    break;
                };
                let parent = p.ppid;
                if parent == current || parent == 0 || !ancestors.insert(parent) {
                    break;
                }
                current = parent;
            }
        }
        ancestors
    }

    /// True when one of `set` sits above `pid`, so `pid` is already inside that chain.
    fn has_ancestor_in(&self, pid: u32, set: &HashSet<u32>) -> bool {
        let mut current = pid;
        for _ in 0..4096 {
            let Some(p) = self.processes.get(&current) else {
                return false;
            };
            let parent = p.ppid;
            if parent == current || parent == 0 {
                return false;
            }
            if set.contains(&parent) {
                return true;
            }
            current = parent;
        }
        false
    }

    fn collect(&self, owner: u32, primary_pids: &HashSet<u32>) -> Vec<SubworkerInfo> {
        let mut workers: Vec<(SubworkerInfo, Option<String>, usize)> = Vec::new();
        let mut stack = vec![(owner, None, 0, false)];
        let mut seen = HashSet::new();
        while let Some((pid, mut chain, depth, mut has_agent)) = stack.pop() {
            if !seen.insert(pid) {
                continue;
            }
            let Some(p) = self.processes.get(&pid) else {
                continue;
            };
            let argv = args(&p.cmdline);
            let exe = executable(&argv);
            let is_launcher = launcher(exe, &argv);
            let agent = runtime(exe);
            if !primary_pids.contains(&pid) && (is_launcher || agent.is_some()) {
                // A launcher below a running worker starts another logical worker, not a wrapper.
                if chain.is_none() || (has_agent && is_launcher) {
                    chain = Some(workers.len());
                    has_agent = false;
                    workers.push((
                        SubworkerInfo {
                            pid,
                            started_at_ms: p.started_at_ms,
                            ..Default::default()
                        },
                        None,
                        0,
                    ));
                }
                let (info, provider, deepest) = &mut workers[chain.unwrap()];
                let lease_ticket = (exe == "lease")
                    .then(|| {
                        argv.iter()
                            .position(|s| basename(s) == "lease")
                            .and_then(|i| argv.get(i + 1))
                            .and_then(|s| ticket(s))
                    })
                    .flatten();
                if info.ticket.is_none() {
                    info.ticket = lease_ticket
                        .or_else(|| ticket(&p.cmdline))
                        .or_else(|| p.cwd.as_deref().and_then(ticket))
                        .or_else(|| p.cwd.as_deref().and_then(worktree_ticket));
                }
                if let Some(value) = flag(&argv, "--provider") {
                    *provider = Some(value.into());
                }
                if let Some(value) = flag(&argv, "--model") {
                    info.model = Some(value.into());
                }
                if depth >= *deepest {
                    *deepest = depth;
                    if p.cwd.is_some() {
                        info.cwd = p.cwd.clone();
                    }
                    if let Some(value) = agent {
                        info.runtime = Some(value.into());
                    } else if matches!(exe, "plan-pick" | "token-ladder") {
                        info.runtime = Some("plan-pick".into());
                    }
                }
                has_agent |= agent.is_some();
            }
            if let Some(index) = chain
                && shell_wrapper(exe)
            {
                let (info, provider, _) = &mut workers[index];
                if info.ticket.is_none() {
                    info.ticket = ticket(&p.cmdline)
                        .or_else(|| p.cwd.as_deref().and_then(worktree_ticket));
                }
                if provider.is_none() {
                    *provider = flag_in_text(&p.cmdline, "--provider");
                }
                if info.model.is_none() {
                    info.model = flag_in_text(&p.cmdline, "--model");
                }
                if let Some(value) = author_model_in_text(&p.cmdline) {
                    if let Some((provider_value, model)) = value.split_once('/') {
                        if provider.is_none() && !provider_value.is_empty() {
                            *provider = Some(provider_value.to_string());
                        }
                        if info.model.is_none() && !model.is_empty() {
                            info.model = Some(model.to_string());
                        }
                    } else if info.model.is_none() {
                        info.model = Some(value);
                    }
                }
            }
            for child in self.children.get(&pid).into_iter().flatten().rev() {
                stack.push((*child, chain, depth + 1, has_agent));
            }
        }
        let mut result: Vec<_> = workers
            .into_iter()
            .map(|(mut info, provider, _)| {
                if provider.is_some() {
                    info.runtime = provider;
                }
                info.label = info
                    .ticket
                    .clone()
                    .or_else(|| {
                        info.cwd
                            .as_deref()
                            .map(basename)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .or_else(|| info.runtime.clone())
                    .unwrap_or_else(|| "Worker".into());
                info
            })
            .collect();
        result.sort_by_key(|info| (info.started_at_ms, info.pid));
        result
    }
}

pub(crate) fn populate_from_snapshot(
    sessions: &mut [SessionSummary],
    metadata: &MetadataStore,
    active: &HashMap<String, u32>,
    panes: &HashMap<String, Vec<u32>>,
    snapshot: &[ProcInfo],
) {
    let tree = ProcessTree::new(snapshot);
    let launchers = launcher_pids(snapshot);
    // Ownership stated in argv (`agy --conversation <id>`) beats an inherited variable.
    let mut argv_owners: HashMap<&str, Vec<u32>> = HashMap::new();
    let mut env_procs: Vec<&ProcInfo> = Vec::new();
    for p in snapshot {
        let argv = args(&p.cmdline);
        match owner_id(&argv) {
            Some(id) => argv_owners.entry(id).or_default().push(p.pid),
            None if p.session_id.is_some() => env_procs.push(p),
            None => {}
        }
    }
    for session in sessions {
        let native = metadata
            .get(&session.id)
            .and_then(|m| m.native_session_id.as_deref());
        let ids: Vec<&str> = std::iter::once(session.id.as_str()).chain(native).collect();
        let mut pids = Vec::new();
        for id in &ids {
            pids.extend(active.get(*id).copied());
            pids.extend(argv_owners.get(id).into_iter().flatten().copied());
        }
        if session.agent == AgentKind::Shell {
            pids.extend(panes.get(&session.id).into_iter().flatten().copied());
        }
        pids.sort_unstable();
        pids.dedup();

        // New hosted Antigravity chats have no conversation id in argv yet. One is an owner
        // unless it runs below an explicit owner or a launcher, where it is that chain's worker.
        // Other inherited runtimes are owners only when nothing explicitly owns the chat.
        let has_explicit_owner = !pids.is_empty();
        let hosted_roots: HashSet<u32> = pids.iter().chain(&launchers).copied().collect();
        let mut detached = Vec::new();
        let mut wrapper_roots = Vec::new();
        for p in env_procs
            .iter()
            .filter(|p| p.session_id.as_deref().is_some_and(|id| ids.contains(&id)))
        {
            let argv = args(&p.cmdline);
            let exe = executable(&argv);
            if session.agent == AgentKind::Antigravity
                && hosted_agy(&argv)
                && !tree.has_ancestor_in(p.pid, &hosted_roots)
            {
                pids.push(p.pid);
                continue;
            }
            if launcher(exe, &argv) {
                detached.push(p.pid);
                continue;
            }
            let Some(agent) = runtime(exe) else {
                wrapper_roots.push(p.pid);
                continue;
            };
            if has_explicit_owner || !runtime_matches_agent(agent, session.agent) {
                detached.push(p.pid);
            } else {
                pids.push(p.pid);
            }
        }
        pids.sort_unstable();
        pids.dedup();
        let owner_ancestors = tree.ancestor_pids(&pids);
        detached.extend(
            wrapper_roots
                .into_iter()
                .filter(|pid| !pids.contains(pid) && !owner_ancestors.contains(pid)),
        );
        detached.sort_unstable();
        detached.dedup();

        // Include owners and all descendants, including primary CLI wrappers.
        let mut owner_descendants: HashSet<u32> = pids.iter().copied().collect();
        let mut stack = pids.clone();
        while let Some(pid) = stack.pop() {
            for child in tree.children.get(&pid).into_iter().flatten() {
                if owner_descendants.insert(*child) {
                    stack.push(*child);
                }
            }
        }
        detached.retain(|pid| !owner_descendants.contains(pid));
        let candidates: HashSet<u32> = detached.iter().copied().collect();
        let mut workers = HashMap::new();
        for pid in &pids {
            for info in tree.workers(*pid) {
                workers.entry(info.pid).or_insert(info);
            }
        }
        for pid in detached {
            // Counting a nested root again would double-count the chain it belongs to.
            if tree.has_ancestor_in(pid, &candidates) {
                continue;
            }
            for info in tree.workers_from_detached_root(pid) {
                workers.entry(info.pid).or_insert(info);
            }
        }
        session.subworkers = workers.into_values().collect();
        session
            .subworkers
            .sort_by_key(|info| (info.started_at_ms, info.pid));
    }
}

pub(crate) struct SessionProcesses {
    pub primary_pids: Vec<u32>,
    pub workers: Vec<SubworkerInfo>,
    #[cfg(unix)]
    pub worker_pids: Vec<u32>,
}

pub(crate) fn snapshot_for_session(
    home: &Path,
    session_id: &str,
    agent: AgentKind,
    active: &HashMap<String, u32>,
) -> SessionProcesses {
    session_processes_from_snapshot(
        session_id,
        agent,
        &MetadataStore::load(home),
        active,
        &read_proc_snapshot(),
    )
}

fn session_processes_from_snapshot(
    session_id: &str,
    agent: AgentKind,
    metadata: &MetadataStore,
    active: &HashMap<String, u32>,
    snapshot: &[ProcInfo],
) -> SessionProcesses {
    let native = metadata
        .get(session_id)
        .and_then(|m| m.native_session_id.as_deref());
    let owns = |id: &str| id == session_id || Some(id) == native;
    let tree = ProcessTree::new(snapshot);
    let mut primary_pids: HashSet<u32> = active
        .iter()
        .filter(|(id, _)| owns(id))
        .map(|(_, pid)| *pid)
        .collect();
    let launchers = launcher_pids(snapshot);
    if agent == AgentKind::Antigravity {
        for p in snapshot {
            let argv = args(&p.cmdline);
            if executable(&argv) == "agy" && owner_id(&argv).is_some_and(owns) {
                primary_pids.insert(p.pid);
            }
        }
        let candidates: HashSet<_> = snapshot
            .iter()
            .filter(|p| {
                p.session_id.as_deref().is_some_and(owns) && hosted_agy(&args(&p.cmdline))
            })
            .map(|p| p.pid)
            .collect();
        let roots: HashSet<_> = primary_pids
            .iter()
            .chain(&candidates)
            .chain(&launchers)
            .copied()
            .collect();
        primary_pids.extend(
            candidates
                .into_iter()
                .filter(|pid| !tree.has_ancestor_in(*pid, &roots)),
        );
    }
    let mut workers = HashMap::new();
    for pid in &primary_pids {
        for worker in tree.workers(*pid) {
            workers.entry(worker.pid).or_insert(worker);
        }
    }
    let primary_list: Vec<_> = primary_pids.iter().copied().collect();
    let excluded_ancestors: HashSet<_> = tree
        .ancestor_pids(&primary_list)
        .into_iter()
        .chain(tree.ancestor_pids(&[std::process::id()]))
        .collect();
    let detached: HashSet<_> = snapshot
        .iter()
        .filter(|p| {
            p.session_id.as_deref().is_some_and(owns)
                && !primary_pids.contains(&p.pid)
                && !excluded_ancestors.contains(&p.pid)
                && !tree.has_ancestor_in(p.pid, &primary_pids)
        })
        .map(|p| p.pid)
        .collect();
    for pid in &detached {
        if !tree.has_ancestor_in(*pid, &detached) {
            for worker in tree.workers_from_detached_root(*pid) {
                workers.entry(worker.pid).or_insert(worker);
            }
        }
    }
    let protected: HashSet<_> = primary_pids
        .iter()
        .copied()
        .chain(active.values().copied())
        .chain([std::process::id()])
        .collect();
    workers.retain(|pid, _| !protected.contains(pid));
    #[cfg(unix)]
    let worker_pids = {
        let mut pids = HashSet::new();
        let mut stack: Vec<_> = workers.keys().copied().collect();
        while let Some(pid) = stack.pop() {
            if protected.contains(&pid) || !pids.insert(pid) {
                continue;
            }
            stack.extend(tree.children.get(&pid).into_iter().flatten().copied());
        }
        pids.into_iter().collect()
    };
    SessionProcesses {
        primary_pids: primary_pids.into_iter().collect(),
        workers: workers.into_values().collect(),
        #[cfg(unix)]
        worker_pids,
    }
}

/// Whether a runtime is the harness the chat itself runs.
fn runtime_matches_agent(runtime: &str, agent: AgentKind) -> bool {
    match agent {
        AgentKind::Claude => runtime == "claude",
        AgentKind::Antigravity => runtime == "agy",
        AgentKind::Codex => runtime == "codex",
        AgentKind::Pi => runtime == "pi",
        AgentKind::Cursor => runtime == "cursor",
        AgentKind::Shell => false,
    }
}

pub(crate) fn populate(
    home: &Path,
    sessions: &mut [SessionSummary],
    metadata: &MetadataStore,
    active: &HashMap<String, u32>,
) {
    if sessions.is_empty() {
        return;
    }
    // Do not rescan every host process for each transcript append or each connected device.
    static SNAPSHOT: std::sync::Mutex<Option<(std::time::Instant, Vec<ProcInfo>)>> =
        std::sync::Mutex::new(None);
    let mut cached = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    if cached
        .as_ref()
        .is_none_or(|(at, _)| at.elapsed() >= std::time::Duration::from_millis(250))
    {
        *cached = None;
        let snapshot = read_proc_snapshot();
        *cached = Some((std::time::Instant::now(), snapshot));
    }
    let snapshot = &cached.as_ref().unwrap().1;
    #[cfg(unix)]
    let mut panes: HashMap<String, Vec<u32>> = HashMap::new();
    #[cfg(not(unix))]
    let panes: HashMap<String, Vec<u32>> = HashMap::new();
    #[cfg(unix)]
    if sessions.iter().any(|s| s.agent == AgentKind::Shell)
        && let Ok(output) = std::process::Command::new("tmux")
            .args(["list-panes", "-a", "-F", "#{session_name}\t#{pane_pid}"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        && output.status.success()
    {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if let Some((id, pid)) = line.split_once('\t')
                && let Ok(pid) = pid.parse()
            {
                panes.entry(id.into()).or_default().push(pid);
            }
        }
    }
    populate_from_snapshot(sessions, metadata, active, &panes, snapshot);
    // Transcript reads must not hold the process snapshot other listings wait on.
    drop(cached);
    // Skip faulting cold native-subagent code pages when no live Claude/Antigravity session exists.
    if sessions
        .iter()
        .any(|s| !s.archived && matches!(s.agent, AgentKind::Claude | AgentKind::Antigravity))
    {
        let now_ms = crate::providers::now_ms();
        for session in sessions {
            if !session.archived
                && matches!(session.agent, AgentKind::Claude | AgentKind::Antigravity)
            {
                crate::subworkers_native::append_active_native_subagents(
                    home, metadata, active, session, now_ms,
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "subworkers_tests.rs"]
mod tests;
