use multibot_proto::{AgentKind, PermissionLevel, SessionSummary};
use serde_json::Value;
use std::path::Path;

pub(crate) fn permission_mode(mode: &str) -> Option<PermissionLevel> {
    match mode {
        "auto" => Some(PermissionLevel::Auto),
        "bypassPermissions" => Some(PermissionLevel::FullAccess),
        "default" | "manual" | "acceptEdits" | "plan" => Some(PermissionLevel::Ask),
        _ => None,
    }
}

pub(crate) fn init_permission(value: &Value) -> Option<PermissionLevel> {
    if value["type"] != "system" || value["subtype"] != "init" {
        return None;
    }
    permission_mode(value["permissionMode"].as_str()?)
}

pub(crate) fn detect_claude_permission_policy(
    home: &Path,
    cwd: Option<&Path>,
) -> (bool, Option<PermissionLevel>) {
    let managed = std::env::var_os("MULTIBOT_CLAUDE_MANAGED_SETTINGS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "/etc/claude-code/managed-settings.json".into());
    let mut paths = vec![
        home.join(".claude/settings.json"),
        home.join(".claude/settings.local.json"),
    ];
    if let Some(cwd) = cwd {
        paths.push(cwd.join(".claude/settings.json"));
        paths.push(cwd.join(".claude/settings.local.json"));
    }
    // Managed defaults take precedence; no lower-priority file can lift a restriction.
    paths.push(managed);
    detect_settings(paths.iter().map(|p| p.as_path()))
}

fn detect_settings<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
) -> (bool, Option<PermissionLevel>) {
    let mut disabled = false;
    let mut default = None;
    for path in paths {
        let Some(value) = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            continue;
        };
        let permissions = &value["permissions"];
        disabled |= permissions["disableBypassPermissionsMode"] == "disable"
            || permissions["disableBypassPermissionsMode"] == true;
        if let Some(mode) = permissions["defaultMode"]
            .as_str()
            .and_then(permission_mode)
        {
            default = Some(mode);
        }
    }
    if disabled && matches!(default, None | Some(PermissionLevel::FullAccess)) {
        default = Some(PermissionLevel::Auto);
    }
    (disabled, default)
}

pub(crate) fn populate(home: &Path, session: &mut SessionSummary) {
    if session.agent != AgentKind::Claude {
        return;
    }
    let (disabled, default) =
        detect_claude_permission_policy(home, session.cwd.as_deref().map(Path::new));
    session.full_access_disabled |= disabled;
    session.effective_permission = session.effective_permission.or(default);
    if session.full_access_disabled
        && matches!(
            session.effective_permission,
            None | Some(PermissionLevel::FullAccess)
        )
    {
        session.effective_permission = Some(PermissionLevel::Auto);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_checks_user_and_project_settings_including_local_files() {
        let home = crate::providers::tests::unique_temp_dir("permission-policy-paths");
        let cwd = home.join("repo");
        for path in [
            home.join(".claude/settings.json"),
            home.join(".claude/settings.local.json"),
            cwd.join(".claude/settings.json"),
            cwd.join(".claude/settings.local.json"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
            )
            .unwrap();
            assert_eq!(
                detect_claude_permission_policy(&home, Some(&cwd)),
                (true, Some(PermissionLevel::Auto))
            );
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn settings_disable_full_access_and_clamp_defaults() {
        let home = crate::providers::tests::unique_temp_dir("permission-policy");
        let settings = home.join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        for disabled in [serde_json::json!("disable"), serde_json::json!(true)] {
            for mode in [None, Some("bypassPermissions"), Some("auto"), Some("plan")] {
                let mut permissions = serde_json::json!({"disableBypassPermissionsMode": disabled});
                if let Some(mode) = mode {
                    permissions["defaultMode"] = mode.into();
                }
                std::fs::write(
                    &settings,
                    serde_json::json!({"permissions": permissions}).to_string(),
                )
                .unwrap();
                assert_eq!(
                    detect_settings([settings.as_path()]),
                    (
                        true,
                        Some(if mode == Some("plan") {
                            PermissionLevel::Ask
                        } else {
                            PermissionLevel::Auto
                        })
                    )
                );
            }
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn settings_precedence_preserves_restrictions_and_ignores_invalid_files() {
        let home = crate::providers::tests::unique_temp_dir("permission-policy");
        let user = home.join("user.json");
        let project = home.join("project.json");
        let managed = home.join("managed.json");
        std::fs::write(
            &user,
            r#"{"permissions":{"disableBypassPermissionsMode":"disable","defaultMode":"auto"}}"#,
        )
        .unwrap();
        std::fs::write(&project, r#"{"permissions":{"disableBypassPermissionsMode":false,"defaultMode":"bypassPermissions"}}"#).unwrap();
        std::fs::write(&managed, r#"{"permissions":{"defaultMode":"default"}}"#).unwrap();
        assert_eq!(
            detect_settings([user.as_path(), project.as_path()]),
            (true, Some(PermissionLevel::Auto))
        );
        assert_eq!(
            detect_settings([user.as_path(), project.as_path(), managed.as_path()]),
            (true, Some(PermissionLevel::Ask))
        );
        std::fs::write(&managed, "invalid").unwrap();
        assert_eq!(detect_settings([managed.as_path()]), (false, None));
        for (mode, expected) in [
            ("auto", PermissionLevel::Auto),
            ("bypassPermissions", PermissionLevel::FullAccess),
            ("default", PermissionLevel::Ask),
            ("manual", PermissionLevel::Ask),
            ("acceptEdits", PermissionLevel::Ask),
            ("plan", PermissionLevel::Ask),
        ] {
            assert_eq!(permission_mode(mode), Some(expected));
        }
        std::fs::remove_dir_all(home).unwrap();
        assert_eq!(
            init_permission(&serde_json::json!({"type":"user", "permissionMode":"auto"})),
            None
        );
    }
}
