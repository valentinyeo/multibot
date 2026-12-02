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

pub(super) fn resolve_antigravity_model(
    model: Option<&str>,
    effort: Option<EffortLevel>,
) -> Option<String> {
    let model = model.or(effort.map(|_| "gemini-4-neon"))?;
    let default_effort = match model {
        "gemini-4-neon" | "gemini-4-hydrogen" | "claude-opus-5-5" => Some(EffortLevel::High),
        "gemini-4-carbon" | "gemini-4-argon" | "gemini-3.8-flash" | "claude-sonnet-5-5" => {
            Some(EffortLevel::Medium)
        }
        _ => None,
    };
    let family = if default_effort.is_some() {
        model
    } else if effort.is_some() {
        ["-xhigh", "-high", "-medium", "-low"]
            .iter()
            .find_map(|suffix| model.strip_suffix(suffix))
            .unwrap_or(model)
    } else {
        return Some(model.to_string());
    };
    if default_effort.is_none() && family == model {
        return Some(model.to_string());
    }
    let suffix = match effort.or(default_effort)? {
        EffortLevel::Low => "low",
        EffortLevel::Medium => "medium",
        EffortLevel::High => "high",
        EffortLevel::Max if matches!(family, "gemini-4-neon" | "gemini-4-hydrogen") => "xhigh",
        EffortLevel::Max => "high",
    };
    Some(format!("{family}-{suffix}"))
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

pub(super) fn resolve_binary(home: &Path, name: &str) -> PathBuf {
    if name == "claude"
        && let Some(path) = std::env::var_os("MULTIBOT_CLAUDE_BIN").filter(|p| !p.is_empty())
    {
        return PathBuf::from(path);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    let fallbacks = [
        home.join(".local/bin").join(name),
        home.join(".claude/local").join(name),
        home.join(".npm-global/bin").join(name),
        home.join(".bun/bin").join(name),
    ];
    for cand in fallbacks {
        if cand.is_file() {
            return cand;
        }
    }
    PathBuf::from(name)
}
