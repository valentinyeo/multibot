use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static CMD_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = CMD_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("multibotd-cmds-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn codex_plugins_use_latest_enabled_version_and_respect_skill_precedence() {
    let home = temp_home("codex-plugins");
    let repo = home.join("repo");
    fs::create_dir_all(&repo).unwrap();
    for (plugin, version, skills) in [
        ("pstack", "0.9.9", vec!["obsolete"]),
        ("pstack", "0.9.158", vec!["older"]),
        ("pstack", "0.9.159", vec!["poteto-mode", "ship"]),
        ("disabled", "1.0.0", vec!["disabled-skill"]),
        ("single", "1.0.0", vec!["single-skill"]),
        ("bare", "1.0.0", vec!["bare-skill"]),
    ] {
        for skill in skills {
            let dir = home.join(format!(
                ".codex/plugins/cache/pstack-claude/{plugin}/{version}/skills/{skill}"
            ));
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {skill}\n---\nPlugin skill"),
            )
            .unwrap();
        }
    }
    // A cache alone must not enable plugins.
    assert!(
        !list_commands(&home, AgentKind::Codex, None)
            .iter()
            .any(|c| c.source == "plugin_skill")
    );
    fs::write(home.join(".codex/config.toml"), "[model]\nname = 'test'\n").unwrap();
    assert!(
        !list_commands(&home, AgentKind::Codex, None)
            .iter()
            .any(|c| c.source == "plugin_skill")
    );
    fs::write(
        home.join(".codex/config.toml"),
        r#"
[plugins."pstack@pstack-claude"] # enabled plugin
 enabled = true # installed
[plugins."disabled@pstack-claude"]
enabled = false
[plugins.'single@pstack-claude']
enabled = true
[plugins.bare@pstack-claude]
enabled = true
[unrelated]
enabled = true
"#,
    )
    .unwrap();
    let commands = list_commands(&home, AgentKind::Codex, None);
    for name in [
        "poteto-mode",
        "pstack:poteto-mode",
        "ship",
        "single-skill",
        "bare-skill",
    ] {
        assert!(
            commands
                .iter()
                .any(|c| c.name == name && c.trigger == "$" && c.source == "plugin_skill"),
            "missing {name}"
        );
    }
    for name in ["obsolete", "older", "disabled-skill"] {
        assert!(
            !commands.iter().any(|c| c.name.contains(name)),
            "unexpected {name}"
        );
    }
    let user = home.join(".agents/skills/poteto-mode");
    fs::create_dir_all(&user).unwrap();
    fs::write(user.join("SKILL.md"), "User override").unwrap();
    assert_eq!(
        list_commands(&home, AgentKind::Codex, Some(&repo))
            .iter()
            .find(|c| c.name == "poteto-mode")
            .unwrap()
            .source,
        "user_skill"
    );
    let project = repo.join(".agents/skills/poteto-mode");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("SKILL.md"), "Project override").unwrap();
    assert_eq!(
        list_commands(&home, AgentKind::Codex, Some(&repo))
            .iter()
            .find(|c| c.name == "poteto-mode")
            .unwrap()
            .source,
        "project_skill"
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn codex_plugin_versions_order_prereleases_and_fall_back_to_directory_names() {
    for (versions, expected) in [
        (vec!["1.0.0-rc.9", "1.0.0-rc.10"], "1.0.0-rc.10"),
        (vec!["1.0.0-rc.10", "1.0.0"], "1.0.0"),
        (vec!["build-a", "build-z"], "build-z"),
    ] {
        let home = temp_home("codex-versions");
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::write(
            home.join(".codex/config.toml"),
            "[plugins.\"test@market\"]\nenabled = true\n",
        )
        .unwrap();
        for version in versions {
            let skill = home.join(format!(
                ".codex/plugins/cache/market/test/{version}/skills/version"
            ));
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                format!("---\ndescription: {version}\n---\n"),
            )
            .unwrap();
        }
        let commands = list_commands(&home, AgentKind::Codex, None);
        assert_eq!(
            commands
                .iter()
                .find(|c| c.name == "version")
                .unwrap()
                .description,
            expected
        );
        fs::remove_dir_all(home).unwrap();
    }
}

#[test]
fn lists_builtins_and_scans_project_and_user_skills_and_commands() {
    let home = temp_home("scan");
    let repo = home.join("workspace/app");
    let sub = repo.join("crates/core");
    fs::create_dir_all(&sub).unwrap();

    // Claude project command & skill + non-invocable skill + builtin override
    fs::create_dir_all(repo.join(".claude/commands/ops")).unwrap();
    fs::write(
        repo.join(".claude/commands/ops/deploy.md"),
        "---\ndescription: Deploy production release\n---\nBody text\n",
    )
    .unwrap();

    fs::create_dir_all(repo.join(".claude/skills/my-skill")).unwrap();
    fs::write(
        repo.join(".claude/skills/my-skill/SKILL.md"),
        "---\nname: my-skill\ndescription: >\n  Multi-line skill\n  description\n---\n# Heading\n",
    )
    .unwrap();

    fs::create_dir_all(repo.join(".claude/skills/hidden")).unwrap();
    fs::write(
        repo.join(".claude/skills/hidden/SKILL.md"),
        "---\nname: hidden-skill\nuser-invocable: false\ndescription: Hidden\n---\n",
    )
    .unwrap();

    // User skill overriding a terminal-only Claude builtin ("theme")
    fs::create_dir_all(home.join(".claude/skills/theme")).unwrap();
    fs::write(
        home.join(".claude/skills/theme/SKILL.md"),
        "---\nname: theme\ndescription: Custom theme skill\n---\n",
    )
    .unwrap();

    let claude_cmds = list_commands(&home, AgentKind::Claude, Some(&sub));
    assert!(
        claude_cmds
            .iter()
            .any(|c| c.name == "compact" && c.source == "builtin" && !c.opens_in_terminal)
    );
    assert!(claude_cmds.iter().any(|c| c.name == "ops:deploy"
        && c.source == "project_command"
        && c.description == "Deploy production release"));
    assert!(claude_cmds.iter().any(|c| c.name == "my-skill"
        && c.source == "project_skill"
        && c.description == "Multi-line skill description"));
    assert!(!claude_cmds.iter().any(|c| c.name == "hidden-skill"));
    // User skill overrides builtin `theme` and flips opens_in_terminal to false
    let theme = claude_cmds.iter().find(|c| c.name == "theme").unwrap();
    assert_eq!(theme.source, "user_skill");
    assert!(!theme.opens_in_terminal);

    // Codex prompts + `$` skills
    fs::create_dir_all(home.join(".codex/prompts")).unwrap();
    fs::write(
        home.join(".codex/prompts/review.md"),
        "# Review PR carefully\n",
    )
    .unwrap();
    fs::create_dir_all(repo.join(".agents/skills/helper")).unwrap();
    fs::write(
        repo.join(".agents/skills/helper/SKILL.md"),
        "---\ndescription: Repo helper\n---\n",
    )
    .unwrap();

    let codex_cmds = list_commands(&home, AgentKind::Codex, Some(&sub));
    assert!(
        codex_cmds
            .iter()
            .any(|c| c.name == "prompts:review" && c.trigger == "/" && c.source == "user_prompt")
    );
    assert!(
        codex_cmds
            .iter()
            .any(|c| c.name == "helper" && c.trigger == "$" && c.source == "project_skill")
    );

    // Antigravity builtins + .agents/skills
    let agy_cmds = list_commands(&home, AgentKind::Antigravity, Some(&sub));
    assert!(
        agy_cmds
            .iter()
            .any(|c| c.name == "teamwork" && c.source == "builtin")
    );
    assert!(
        agy_cmds
            .iter()
            .any(|c| c.name == "helper" && c.trigger == "/" && c.source == "project_skill")
    );

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn frontmatter_strips_inline_comments_and_handles_empty_block() {
    let home = temp_home("fm-edge");
    let repo = home.join("repo");
    fs::create_dir_all(repo.join(".claude/skills/hidden2")).unwrap();
    fs::write(
            repo.join(".claude/skills/hidden2/SKILL.md"),
            "---\nname: hidden2\nuser-invocable: false # internal only\ndescription: Hide me too\n---\n",
        )
        .unwrap();

    fs::create_dir_all(repo.join(".claude/skills/emptyfm")).unwrap();
    fs::write(
        repo.join(".claude/skills/emptyfm/SKILL.md"),
        "---\n---\n# Real heading\n",
    )
    .unwrap();

    fs::create_dir_all(repo.join(".claude/skills/quoted-hash")).unwrap();
    fs::write(
        repo.join(".claude/skills/quoted-hash/SKILL.md"),
        "---\nname: quoted-hash\ndescription: \"C# guide\" # trailing comment\n---\n",
    )
    .unwrap();

    fs::create_dir_all(repo.join(".claude/skills/indented-comment")).unwrap();
    fs::write(
            repo.join(".claude/skills/indented-comment/SKILL.md"),
            "---\nname: indented-comment\nuser-invocable: false\n  # indented comment under scalar\ndescription: Hidden too\n---\n",
        )
        .unwrap();

    let cmds = list_commands(&home, AgentKind::Claude, Some(&repo));
    assert!(
        !cmds.iter().any(|c| c.name == "hidden2"),
        "user-invocable: false # comment must exclude skill"
    );
    assert!(
        !cmds.iter().any(|c| c.name == "indented-comment"),
        "indented comment line under user-invocable: false must not corrupt value"
    );
    let emptyfm = cmds
        .iter()
        .find(|c| c.name == "emptyfm")
        .expect("emptyfm skill must be listed");
    assert_eq!(emptyfm.description, "Real heading");

    let quoted = cmds
        .iter()
        .find(|c| c.name == "quoted-hash")
        .expect("quoted-hash skill must be listed");
    assert_eq!(quoted.description, "C# guide");

    let _ = fs::remove_dir_all(&home);
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn antigravity_lists_plugin_skills_with_precedence() {
    let home = temp_home("agy-plugins");
    let repo = home.join("workspace/agy-app");
    fs::create_dir_all(repo.join("src")).unwrap();
    let plugins = home.join(".gemini/config/plugins");

    write(
        &plugins.join("pstack/skills/unslop/SKILL.md"),
        "---\nname: unslop\ndescription: Cut AI tells\n---\n",
    );
    write(
        &plugins.join("pstack/skills/poteto-mode/SKILL.md"),
        "---\nname: poteto-mode\ndescription: Plugin style\n---\n",
    );
    write(
        &plugins.join("pstack/skills/plan/SKILL.md"),
        "---\nname: plan\ndescription: Plugin plan\n---\n",
    );
    write(
        &plugins.join("pstack/skills/hidden-plugin/SKILL.md"),
        "---\nname: hidden-plugin\nuser-invocable: false\ndescription: Hidden\n---\n",
    );
    write(
        &plugins.join("pstack/commands/ship.md"),
        "---\ndescription: Ship a ticket\n---\n",
    );
    write(
        &home.join(".gemini/antigravity-cli/builtin/skills/builtin-guide/SKILL.md"),
        "---\ndescription: Builtin guide\n---\n",
    );

    // User and project skills of the same name must win over the plugin copies.
    write(
        &home.join(".gemini/config/skills/poteto-mode/SKILL.md"),
        "---\nname: poteto-mode\ndescription: User style\n---\n",
    );
    write(
        &repo.join(".agents/skills/builtin-guide/SKILL.md"),
        "---\ndescription: Project guide\n---\n",
    );

    let cmds = list_commands(&home, AgentKind::Antigravity, Some(&repo.join("src")));

    let unslop = cmds
        .iter()
        .find(|c| c.name == "unslop")
        .expect("plugin skill must be listed");
    assert_eq!(unslop.source, "plugin_skill");
    assert_eq!(unslop.trigger, "/");
    assert_eq!(unslop.description, "Cut AI tells");

    let poteto = cmds.iter().find(|c| c.name == "poteto-mode").unwrap();
    assert_eq!(
        poteto.source, "user_skill",
        "user skill must win over plugin"
    );

    let plan = cmds.iter().find(|c| c.name == "plan").unwrap();
    assert_eq!(plan.source, "plugin_skill", "plugin must win over builtin");
    assert_eq!(plan.description, "Plugin plan");

    let guide = cmds.iter().find(|c| c.name == "builtin-guide").unwrap();
    assert_eq!(guide.source, "project_skill", "project skill must win");
    assert_eq!(guide.description, "Project guide");

    assert!(!cmds.iter().any(|c| c.name == "hidden-plugin"));
    assert!(cmds.iter().any(|c| c.name == "ship"
        && c.source == "plugin_command"
        && c.description == "Ship a ticket"));

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn antigravity_lists_user_skills_the_model_may_not_auto_invoke() {
    let home = temp_home("agy-manual-skill");
    // Shaped like ~/.gemini/config/skills/valentin-mode/SKILL.md: only the user may invoke it.
    write(
        &home.join(".gemini/config/skills/valentin-mode/SKILL.md"),
        "---\nname: valentin-mode\ndescription: >-\n  Work in Valentin's style.\n  Starts only when invoked.\ndisable-model-invocation: true\nhooks:\n  Stop:\n    - hooks:\n        - type: command\n---\n# Valentin mode\n",
    );

    let cmds = list_commands(&home, AgentKind::Antigravity, None);
    let skill = cmds
        .iter()
        .find(|c| c.name == "valentin-mode")
        .expect("user-invoked skill must be listed");
    assert_eq!(skill.trigger, "/");
    assert_eq!(skill.source, "user_skill");
    assert_eq!(
        skill.description,
        "Work in Valentin's style. Starts only when invoked."
    );

    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[test]
fn antigravity_follows_symlinked_plugin_dirs() {
    use std::os::unix::fs::symlink;

    let home = temp_home("agy-plugin-link");
    let outside = home.join("checkout/shared-plugin");
    write(
        &outside.join("skills/linked-skill/SKILL.md"),
        "---\nname: linked-skill\ndescription: Symlinked plugin skill\n---\n",
    );
    let plugins = home.join(".gemini/config/plugins");
    fs::create_dir_all(&plugins).unwrap();
    symlink(&outside, plugins.join("linked-plugin")).unwrap();

    let cmds = list_commands(&home, AgentKind::Antigravity, None);
    let linked = cmds
        .iter()
        .find(|c| c.name == "linked-skill")
        .expect("symlinked plugin skill must be listed");
    assert_eq!(linked.source, "plugin_skill");

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn claude_lists_enabled_plugin_skills_and_respects_local_scope() {
    let home = temp_home("claude-plugins");
    let repo = home.join("projects/app");
    fs::create_dir_all(repo.join("src")).unwrap();

    let install = home.join(".claude/plugins/cache/market/pstack/1.0.0");
    write(
        &install.join("skills/poteto-mode/SKILL.md"),
        "---\nname: poteto-mode\ndescription: Concise style\n---\n",
    );
    write(
        &install.join("commands/ship.md"),
        "---\ndescription: Ship ticket\n---\n",
    );

    let disabled = home.join(".claude/plugins/cache/market/off/1.0.0");
    write(
        &disabled.join("skills/off-skill/SKILL.md"),
        "---\ndescription: Disabled skill\n---\n",
    );

    let elsewhere = home.join(".claude/plugins/cache/market/elsewhere/1.0.0");
    write(
        &elsewhere.join("skills/elsewhere-skill/SKILL.md"),
        "---\ndescription: Other project skill\n---\n",
    );

    let here = home.join(".claude/plugins/cache/market/here/1.0.0");
    write(
        &here.join("skills/here-skill/SKILL.md"),
        "---\ndescription: This project skill\n---\n",
    );

    write(
        &home.join(".claude/settings.json"),
        r#"{"enabledPlugins":{"pstack@market":true,"off@market":false,"elsewhere@market":true,"here@market":true}}"#,
    );
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        &format!(
            r#"{{"version":2,"plugins":{{
                  "pstack@market":[{{"scope":"user","installPath":{}}}],
                  "off@market":[{{"scope":"user","installPath":{}}}],
                  "elsewhere@market":[{{"scope":"local","projectPath":"/somewhere/else","installPath":{}}}],
                  "here@market":[{{"scope":"local","projectPath":{},"installPath":{}}}]
                }}}}"#,
            json_str(&install),
            json_str(&disabled),
            json_str(&elsewhere),
            json_str(&repo),
            json_str(&here),
        ),
    );

    let cmds = list_commands(&home, AgentKind::Claude, Some(&repo.join("src")));

    let poteto = cmds
        .iter()
        .find(|c| c.name == "pstack:poteto-mode")
        .expect("enabled plugin skill must be namespaced by plugin name");
    assert_eq!(poteto.source, "plugin_skill");
    assert_eq!(poteto.description, "Concise style");

    assert!(
        cmds.iter()
            .any(|c| c.name == "pstack:ship" && c.source == "plugin_command")
    );
    assert!(
        cmds.iter()
            .any(|c| c.name == "here:here-skill" && c.source == "plugin_skill")
    );

    assert!(!cmds.iter().any(|c| c.name.contains("off-skill")));
    assert!(
        !cmds.iter().any(|c| c.name.contains("elsewhere-skill")),
        "local-scope plugin for another project must not be listed"
    );

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn claude_plugin_scan_survives_missing_and_broken_json() {
    let home = temp_home("claude-plugin-json");
    fs::create_dir_all(home.join(".claude/plugins")).unwrap();

    // No settings file at all.
    let cmds = list_commands(&home, AgentKind::Claude, None);
    assert!(
        cmds.iter()
            .any(|c| c.name == "clear" && c.source == "builtin")
    );

    // Broken settings JSON.
    write(&home.join(".claude/settings.json"), "{not json");
    let cmds = list_commands(&home, AgentKind::Claude, None);
    assert!(cmds.iter().any(|c| c.name == "clear"));

    // Valid settings, broken install manifest.
    write(
        &home.join(".claude/settings.json"),
        r#"{"enabledPlugins":{"pkg@m":true}}"#,
    );
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        "not json at all",
    );
    let cmds = list_commands(&home, AgentKind::Claude, None);
    assert!(cmds.iter().any(|c| c.name == "clear"));

    // Valid JSON with junk record shapes and a missing install path.
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        r#"{"plugins":{"pkg@m":[{"scope":"user"},"nope",{"installPath":123},{"scope":"local","installPath":"/definitely/missing/dir"}]}}"#,
    );
    let cmds = list_commands(&home, AgentKind::Claude, None);
    assert!(cmds.iter().any(|c| c.name == "clear"));

    // plugins map in wrapped form, with a project record missing projectPath.
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        r#"{"plugins":{"pkg@m":[{"scope":"local","installPath":"/definitely/missing/dir"}]}}"#,
    );
    let with_cwd = list_commands(&home, AgentKind::Claude, Some(&home));
    assert!(with_cwd.iter().any(|c| c.name == "clear"));
    assert!(with_cwd.iter().all(|c| !c.name.starts_with("pkg:")));

    let _ = fs::remove_dir_all(&home);
}

fn json_str(path: &Path) -> String {
    let escaped = path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[test]
fn pi_discovers_user_project_skills_and_prompts() {
    let home = temp_home("pi-skills");
    let repo = home.join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    for (root, name, body) in [
        (".pi/agent/skills", "shared", "User skill"),
        (".agents/skills", "common", "Common skill"),
        ("repo/.pi/skills", "shared", "Project override"),
        ("repo/.agents/skills", "project", "Project skill"),
        (
            "repo/.pi/skills",
            "manual",
            "---\ndisable-model-invocation: true\n---\nManual skill",
        ),
        (
            ".pi/agent/skills",
            "hidden",
            "---\nuser-invocable: false\n---\nHidden skill",
        ),
        (".pi/agent/skills", "bad", "---\nname: /\n---\nBad skill"),
    ] {
        write(&home.join(root).join(name).join("SKILL.md"), body);
    }
    write(
        &home.join(".pi/agent/skills/invalid-utf8/SKILL.md"),
        "placeholder",
    );
    fs::write(home.join(".pi/agent/skills/invalid-utf8/SKILL.md"), [0xff]).unwrap();
    write(
        &home.join(".pi/agent/prompts/user-prompt.md"),
        "User prompt",
    );
    write(
        &repo.join(".pi/prompts/project-prompt.md"),
        "Project prompt",
    );
    let commands = list_commands(&home, AgentKind::Pi, Some(&repo.join("src")));
    for (name, source) in [
        ("shared", "project_skill"),
        ("common", "user_skill"),
        ("project", "project_skill"),
        ("manual", "project_skill"),
        ("user-prompt", "user_prompt"),
        ("project-prompt", "project_prompt"),
    ] {
        let item = commands.iter().find(|c| c.name == name).unwrap();
        assert_eq!(item.source, source);
        assert_eq!(item.trigger, "/");
    }
    assert_eq!(commands.iter().filter(|c| c.name == "shared").count(), 1);
    assert_eq!(
        commands
            .iter()
            .find(|c| c.name == "shared")
            .unwrap()
            .description,
        "Project override"
    );
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c.name.as_str(), "hidden" | "bad"))
    );
    assert!(commands.iter().any(|c| c.name == "invalid-utf8"));
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn pi_discovers_symlinked_user_skill() {
    let home = temp_home("pi-linked");
    let outside = home.join("checkout/linked-skill");
    write(&outside.join("SKILL.md"), "Linked skill");
    let skills = home.join(".pi/agent/skills");
    fs::create_dir_all(&skills).unwrap();
    std::os::unix::fs::symlink(&outside, skills.join("linked-skill")).unwrap();
    let commands = list_commands(&home, AgentKind::Pi, None);
    let item = commands.iter().find(|c| c.name == "linked-skill").unwrap();
    assert_eq!(item.source, "user_skill");
    assert_eq!(item.trigger, "/");
    fs::remove_dir_all(home).unwrap();
}

/// `/rename` must be a live command (never terminal-only) for every harness Multibot syncs
/// a rename into, so the picker inserts it into the composer instead of launching a CLI.
#[test]
fn rename_is_a_live_builtin_for_all_synced_harnesses() {
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::Antigravity,
    ] {
        let home = temp_home("rename-live");
        let commands = list_commands(&home, agent, None);
        let rename = commands
            .iter()
            .find(|c| c.name == "rename")
            .unwrap_or_else(|| panic!("{agent:?} has no /rename builtin"));
        assert_eq!(rename.trigger, "/", "{agent:?}");
        assert_eq!(rename.source, "builtin", "{agent:?}");
        assert!(!rename.opens_in_terminal, "{agent:?} /rename stays live");
        assert_eq!(rename.description, "Rename current session", "{agent:?}");
        // Exactly one entry, so the picker never shows a terminal twin.
        assert_eq!(
            commands.iter().filter(|c| c.name == "rename").count(),
            1,
            "{agent:?}"
        );
        fs::remove_dir_all(home).unwrap();
    }
}

#[test]
fn pi_and_cursor_differ_only_on_rename() {
    let home = temp_home("pi-cursor");
    let pi: Vec<String> = list_commands(&home, AgentKind::Pi, None)
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(pi, vec!["fork".to_string(), "rename".to_string()]);
    let cursor: Vec<String> = list_commands(&home, AgentKind::Cursor, None)
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(cursor, vec!["fork".to_string()]);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn fork_is_a_live_builtin_for_every_agent() {
    let home = temp_home("fork-live");
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::Cursor,
        AgentKind::Antigravity,
    ] {
        let forks: Vec<_> = list_commands(&home, agent, None)
            .into_iter()
            .filter(|c| c.name == "fork")
            .collect();
        assert_eq!(forks.len(), 1, "{agent:?}");
        assert!(!forks[0].opens_in_terminal, "{agent:?}");
    }
    assert!(list_commands(&home, AgentKind::Shell, None).is_empty());
    fs::remove_dir_all(home).unwrap();
}
