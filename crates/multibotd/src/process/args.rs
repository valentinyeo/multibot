use super::*;

pub(super) fn build_pi_cursor_args(
    agent: AgentKind,
    session_id: &str,
    source_path: &Path,
    native_id: Option<&str>,
    text: &str,
    is_new: bool,
    options: Option<&SessionOptions>,
) -> Result<Vec<String>> {
    if session_id.is_empty() || session_id.starts_with('-') {
        return Err(anyhow!("invalid session id"));
    }
    let mut args = match agent {
        AgentKind::Pi => vec![
            "--print".into(),
            "--session".into(),
            source_path.to_string_lossy().into_owned(),
        ],
        AgentKind::Cursor => {
            let mut args = vec![
                "--print".into(),
                "--output-format".into(),
                "stream-json".into(),
            ];
            let owned = source_path
                .components()
                .any(|c| c.as_os_str() == ".multibot");
            if let Some(id) = native_id.or_else(|| (!is_new && !owned).then_some(session_id)) {
                if id.is_empty() || id.starts_with('-') {
                    return Err(anyhow!("invalid Cursor session id"));
                }
                args.extend(["--resume".into(), id.into()]);
            }
            args
        }
        _ => return Err(anyhow!("expected Pi or Cursor")),
    };
    validate_options(agent, options)?;
    if agent == AgentKind::Pi {
        if let Some(model) = options.and_then(|o| o.model.as_ref()) {
            args.extend(["--model".into(), model.clone()]);
        }
        if let Some(effort) = options.and_then(|o| o.effort) {
            args.extend(["--thinking".into(), effort_value(effort, false).into()]);
        }
        match options.and_then(|o| o.permission) {
            Some(PermissionLevel::Ask) => {
                args.extend(["--exclude-tools".into(), "edit,write,bash".into()])
            }
            Some(PermissionLevel::Auto) => args.extend(["--exclude-tools".into(), "bash".into()]),
            None | Some(PermissionLevel::FullAccess) => {}
        }
    } else if matches!(
        options.and_then(|o| o.permission),
        None | Some(PermissionLevel::FullAccess)
    ) {
        args.insert(0, "--force".into());
    }
    args.extend(["--".into(), text.into()]);
    Ok(args)
}

pub(super) fn normalize_claude_model_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.chars().any(char::is_whitespace) {
        return Some(trimmed.to_string());
    }
    match trimmed.split_whitespace().next()?.to_lowercase().as_str() {
        "opus" => Some("opus".into()),
        "sonnet" => Some("sonnet".into()),
        "haiku" => Some("haiku".into()),
        "fable" => Some("fable".into()),
        _ => None,
    }
}

pub(super) fn build_claude_args(
    session_id: &str,
    is_new_session: bool,
    options: Option<&SessionOptions>,
    full_access_disabled: bool,
) -> Result<Vec<String>> {
    if session_id.trim().is_empty() || session_id.starts_with('-') {
        return Err(anyhow!("invalid session_id for claude CLI: {session_id:?}"));
    }
    let flag = if is_new_session {
        "--session-id"
    } else {
        "--resume"
    };
    let mut args = vec![
        flag.into(),
        session_id.into(),
        "--print".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--permission-prompt-tool".into(),
        "stdio".into(),
    ];
    if let Some(options) = options {
        if let Some(model) = options
            .model
            .as_deref()
            .and_then(normalize_claude_model_arg)
        {
            args.extend(["--model".into(), model]);
        }
        if let Some(effort) = options.effort {
            args.extend(["--effort".into(), effort_value(effort, false).into()]);
        }
    }
    let mode = match options
        .and_then(|o| o.permission)
        .unwrap_or(PermissionLevel::FullAccess)
    {
        PermissionLevel::Ask => "default",
        PermissionLevel::Auto => "auto",
        PermissionLevel::FullAccess if full_access_disabled => "auto",
        PermissionLevel::FullAccess => "bypassPermissions",
    };
    args.extend(["--permission-mode".into(), mode.into()]);
    Ok(args)
}

pub(super) fn build_codex_args(
    session_id: &str,
    text: &str,
    is_new_session: bool,
    options: Option<&SessionOptions>,
) -> Result<Vec<String>> {
    let mut args = vec!["exec".into()];
    if !is_new_session {
        if session_id.trim().is_empty() || session_id.starts_with('-') {
            return Err(anyhow!("invalid session_id for codex CLI: {session_id:?}"));
        }
        args.extend(["resume".into(), session_id.into()]);
    }
    args.push("--skip-git-repo-check".into());
    if let Some(options) = options {
        if let Some(model) = &options.model {
            args.extend(["--model".into(), model.clone()]);
        }
        if let Some(effort) = options.effort {
            args.extend([
                "-c".into(),
                format!("model_reasoning_effort=\"{}\"", effort_value(effort, true)),
            ]);
        }
    }
    // Config works for both exec and exec resume; resume has no --sandbox flag.
    let (sandbox, approval) = match options
        .and_then(|o| o.permission)
        .unwrap_or(PermissionLevel::FullAccess)
    {
        PermissionLevel::Ask => ("read-only", "on-request"),
        PermissionLevel::Auto => ("workspace-write", "on-request"),
        PermissionLevel::FullAccess => ("danger-full-access", "never"),
    };
    args.extend([
        "-c".into(),
        format!("sandbox_mode=\"{sandbox}\""),
        "-c".into(),
        format!("approval_policy=\"{approval}\""),
    ]);
    args.extend(["--".into(), text.into()]);
    Ok(args)
}

pub(super) fn effort_value(effort: EffortLevel, codex: bool) -> &'static str {
    match effort {
        EffortLevel::Low => "low",
        EffortLevel::Medium => "medium",
        EffortLevel::High => "high",
        EffortLevel::Max if codex => "xhigh",
        EffortLevel::Max => "max",
    }
}

/// The model an Antigravity effort override applies to when the chat names none.
pub(super) const DEFAULT_ANTIGRAVITY_MODEL: &str = "gemini-4-neon";

pub(super) fn resolve_antigravity_model(
    model: Option<&str>,
    effort: Option<EffortLevel>,
) -> Option<String> {
    let model = model.or(effort.map(|_| DEFAULT_ANTIGRAVITY_MODEL))?;
    let (base, own_effort) = strip_antigravity_effort_suffix(model);
    // A display name takes no suffix, and a concrete id already carries its effort.
    if model.contains(' ') || (own_effort.is_some() && effort.is_none()) {
        return Some(model.to_string());
    }
    let family = model_family(AgentKind::Antigravity, base);
    let default_effort = match (family, base) {
        (Some("neon" | "helium" | "hydrogen"), _) | (_, "claude-opus-5-5") => {
            Some(EffortLevel::High)
        }
        (Some("carbon"), _) | (_, "gemini-4-argon" | "gemini-3.8-flash" | "claude-sonnet-5-5") => {
            Some(EffortLevel::Medium)
        }
        _ => None,
    };
    if default_effort.is_none() && own_effort.is_none() {
        return Some(model.to_string());
    }
    let suffix = match effort.or(default_effort)? {
        EffortLevel::Low => "low",
        EffortLevel::Medium => "medium",
        EffortLevel::High => "high",
        EffortLevel::Max if matches!(family, Some("neon" | "helium" | "hydrogen")) => "xhigh",
        EffortLevel::Max => "high",
    };
    Some(format!("{base}-{suffix}"))
}

pub(super) fn build_antigravity_args(
    conversation: Option<&str>,
    options: Option<&SessionOptions>,
) -> Vec<String> {
    let mut args = vec![
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
    ];
    if let Some(model) = resolve_antigravity_model(
        options.and_then(|o| o.model.as_deref()),
        options.and_then(|o| o.effort),
    ) {
        args.extend(["--model".into(), model]);
    }
    match options.and_then(|o| o.permission) {
        None | Some(PermissionLevel::FullAccess) => {
            args.push("--dangerously-skip-permissions".into())
        }
        Some(PermissionLevel::Auto) => args.extend(["--mode".into(), "auto".into()]),
        Some(PermissionLevel::Ask) => args.extend(["--mode".into(), "accept-edits".into()]),
    }
    args.push("--print=".into());
    if let Some(id) = conversation {
        args.extend(["--conversation".into(), id.into()]);
    }
    args
}

pub(super) fn validate_options(agent: AgentKind, options: Option<&SessionOptions>) -> Result<()> {
    let Some(options) = options.filter(|o| !o.is_default()) else {
        return Ok(());
    };
    // A Shell has no model; the field only picks the program for a local Windows shell.
    if agent == AgentKind::Shell {
        let known_shell = options
            .model
            .as_deref()
            .is_none_or(|id| LocalWindowsShell::from_id(id).is_some());
        if !known_shell || options.effort.is_some() || options.permission.is_some() {
            return Err(anyhow!("Shell only accepts pwsh or cmd"));
        }
        return Ok(());
    }
    let caps = agent.capabilities();
    if (!caps.model && options.model.is_some())
        || (!caps.effort && options.effort.is_some())
        || (!caps.max_effort && options.effort == Some(EffortLevel::Max))
        || (!caps.permission && options.permission.is_some())
    {
        return Err(anyhow!(
            "{} does not support composer overrides; use agent defaults",
            agent.label()
        ));
    }
    if options.model.as_ref().is_some_and(|m| {
        m.trim().is_empty()
            || m.starts_with('-')
            || m.len() > 128
            || m.chars().any(char::is_control)
    }) {
        return Err(anyhow!("invalid model name"));
    }
    Ok(())
}

pub(super) fn mint_uuid_v4(seq: u64, salt: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!("{nanos}-{}-{seq}-{salt}", std::process::id());
    let hex = sha256_hex(seed.as_bytes());
    let mut b = [0u8; 16];
    for i in 0..16 {
        b[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0);
    }
    // RFC 4122 version 4 & variant 1 bits
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

pub(crate) fn agent_binary_name(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Claude => Some("claude"),
        AgentKind::Codex => Some("codex"),
        AgentKind::Antigravity => Some("agy"),
        AgentKind::Pi => Some("pi"),
        AgentKind::Cursor => Some("cursor-agent"),
        AgentKind::Shell => None,
    }
}

pub(crate) fn is_binary_installed(home: &Path, name: &str) -> bool {
    resolve_binary(home, name).is_file()
}

/// Normalizes Windows `PATHEXT` entries (or `[".exe", ".cmd", ".bat", ""]` when unset),
/// always placing `.exe` first when present so native executables take precedence over `.cmd`/`.bat`.
#[cfg(any(windows, test))]
pub(crate) fn windows_pathext_extensions(pathext: Option<&std::ffi::OsStr>) -> Vec<String> {
    let mut exts: Vec<String> = match pathext.and_then(|v| v.to_str()) {
        Some(raw) => raw
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let lower = s.to_ascii_lowercase();
                if lower.starts_with('.') {
                    lower
                } else {
                    format!(".{lower}")
                }
            })
            .collect(),
        None => Vec::new(),
    };
    if exts.is_empty() {
        return vec![
            ".exe".to_string(),
            ".cmd".to_string(),
            ".bat".to_string(),
            String::new(),
        ];
    }
    if let Some(pos) = exts.iter().position(|e| e == ".exe")
        && pos > 0
    {
        let exe = exts.remove(pos);
        exts.insert(0, exe);
    }
    let mut deduped = Vec::with_capacity(exts.len() + 1);
    for ext in exts {
        if !deduped.contains(&ext) {
            deduped.push(ext);
        }
    }
    if !deduped.iter().any(String::is_empty) {
        deduped.push(String::new());
    }
    deduped
}

pub(crate) fn binary_search_dirs(
    home: &Path,
    path_var: Option<&std::ffi::OsStr>,
    local_app_data: Option<&std::ffi::OsStr>,
    app_data: Option<&std::ffi::OsStr>,
    include_windows_dirs: bool,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path_var) = path_var {
        dirs.extend(std::env::split_paths(path_var).filter(|d| !d.as_os_str().is_empty()));
    }
    dirs.push(home.join(".local/bin"));
    dirs.push(home.join(".claude/local"));
    dirs.push(home.join(".npm-global/bin"));
    dirs.push(home.join(".bun/bin"));
    if include_windows_dirs {
        if let Some(local) = local_app_data.filter(|v| !v.is_empty()) {
            let local = PathBuf::from(local);
            dirs.push(local.join("agy/bin"));
            dirs.push(local.join("Programs/OpenAI/Codex/bin"));
            dirs.push(local.join("Programs/pi-rust"));
        }
        if let Some(roaming) = app_data.filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(roaming).join("npm"));
        }
    }
    dirs
}

pub(crate) fn probe_binary_in_dirs(
    dirs: &[PathBuf],
    name: &str,
    extensions: Option<&[String]>,
) -> Option<PathBuf> {
    let has_ext = Path::new(name).extension().is_some();
    for dir in dirs {
        if has_ext {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        match extensions {
            Some(exts) => {
                for ext in exts {
                    let candidate = if ext.is_empty() {
                        dir.join(name)
                    } else {
                        dir.join(format!("{name}{ext}"))
                    };
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            None => {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub(crate) fn resolve_binary_with_path(
    home: &Path,
    path_var: Option<&std::ffi::OsStr>,
    name: &str,
) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA");
        let app_data = std::env::var_os("APPDATA");
        let pathext = std::env::var_os("PATHEXT");
        let exts = windows_pathext_extensions(pathext.as_deref());
        let dirs = binary_search_dirs(
            home,
            path_var,
            local_app_data.as_deref(),
            app_data.as_deref(),
            true,
        );
        probe_binary_in_dirs(&dirs, name, Some(&exts))
    }
    #[cfg(not(windows))]
    {
        let dirs = binary_search_dirs(home, path_var, None, None, false);
        probe_binary_in_dirs(&dirs, name, None)
    }
}

pub(super) fn resolve_binary(home: &Path, name: &str) -> PathBuf {
    if name == "claude"
        && let Some(path) = std::env::var_os("MULTIBOT_CLAUDE_BIN").filter(|p| !p.is_empty())
    {
        return PathBuf::from(path);
    }
    let path_var = std::env::var_os("PATH");
    resolve_binary_with_path(home, path_var.as_deref(), name)
        .unwrap_or_else(|| PathBuf::from(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "multibotd-args-{tag}-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn windows_pathext_prefers_exe_and_handles_unset_or_mixed_case() {
        assert_eq!(
            windows_pathext_extensions(None),
            vec![".exe", ".cmd", ".bat", ""]
        );
        assert_eq!(
            windows_pathext_extensions(Some(OsStr::new(""))),
            vec![".exe", ".cmd", ".bat", ""]
        );
        assert_eq!(
            windows_pathext_extensions(Some(OsStr::new(".COM;.CMD;EXE;.BAT;.exe"))),
            vec![".exe", ".com", ".cmd", ".bat", ""]
        );
    }

    #[test]
    fn probe_binary_prefers_exe_over_cmd_and_falls_back_to_windows_install_dirs() {
        let root = temp_dir("win-resolve");
        let home = root.join("home");
        let path_dir = root.join("path");
        let local_app = root.join("localappdata");
        let app_data = root.join("appdata");
        let agy_dir = local_app.join("agy/bin");
        let codex_dir = local_app.join("Programs/OpenAI/Codex/bin");
        let pi_dir = local_app.join("Programs/pi-rust");
        let npm_dir = app_data.join("npm");
        for dir in [&home, &path_dir, &agy_dir, &codex_dir, &pi_dir, &npm_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }

        // Prefer .exe over .cmd in the same directory even when PATHEXT lists .CMD first.
        let claude_cmd = path_dir.join("claude.cmd");
        let claude_exe = path_dir.join("claude.exe");
        std::fs::write(&claude_cmd, "@echo off\r\n").unwrap();
        let exts = windows_pathext_extensions(Some(OsStr::new(".CMD;.EXE;.BAT")));
        let dirs = binary_search_dirs(
            &home,
            Some(path_dir.as_os_str()),
            Some(local_app.as_os_str()),
            Some(app_data.as_os_str()),
            true,
        );
        assert_eq!(
            probe_binary_in_dirs(&dirs, "claude", Some(&exts)),
            Some(claude_cmd.clone())
        );
        std::fs::write(&claude_exe, "MZ").unwrap();
        assert_eq!(
            probe_binary_in_dirs(&dirs, "claude", Some(&exts)),
            Some(claude_exe)
        );

        // Fallback Windows install directories when not in PATH.
        let agy_exe = agy_dir.join("agy.exe");
        let codex_exe = codex_dir.join("codex.exe");
        let pi_exe = pi_dir.join("pi.exe");
        let npm_cmd = npm_dir.join("cursor-agent.cmd");
        for file in [&agy_exe, &codex_exe, &pi_exe, &npm_cmd] {
            std::fs::write(file, "stub").unwrap();
        }
        let dirs_no_path = binary_search_dirs(
            &home,
            None,
            Some(local_app.as_os_str()),
            Some(app_data.as_os_str()),
            true,
        );
        assert_eq!(
            probe_binary_in_dirs(&dirs_no_path, "agy", Some(&exts)),
            Some(agy_exe)
        );
        assert_eq!(
            probe_binary_in_dirs(&dirs_no_path, "codex", Some(&exts)),
            Some(codex_exe)
        );
        assert_eq!(
            probe_binary_in_dirs(&dirs_no_path, "pi", Some(&exts)),
            Some(pi_exe)
        );
        assert_eq!(
            probe_binary_in_dirs(&dirs_no_path, "cursor-agent", Some(&exts)),
            Some(npm_cmd)
        );
        assert_eq!(
            probe_binary_in_dirs(&dirs_no_path, "missing-cli", Some(&exts)),
            None
        );

        std::fs::remove_dir_all(root).unwrap();
    }
}
