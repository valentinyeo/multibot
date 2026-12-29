use super::*;

/// The desktop runs `/fork` itself, for every agent, so no CLI ever receives it.
const FORK_DESCRIPTION: &str =
    "Fork a fresh chat from the last reply without touching this session";

fn builtin_item(name: &str, description: &str, opens_in_terminal: bool) -> SlashCommandItem {
    SlashCommandItem {
        name: name.to_string(),
        description: description.to_string(),
        trigger: "/".to_string(),
        source: "builtin".to_string(),
        opens_in_terminal,
    }
}

pub(super) fn builtin_commands(agent: AgentKind) -> Vec<SlashCommandItem> {
    match agent {
        AgentKind::Shell => Vec::new(),
        AgentKind::Claude => {
            let live = [
                ("clear", "Clear conversation history"),
                ("compact", "Compact conversation context"),
                ("context", "Visualize current context usage"),
                ("cost", "Show token usage and cost"),
                ("doctor", "Check Claude Code health"),
                ("fork", FORK_DESCRIPTION),
                ("help", "Show available commands"),
                ("init", "Initialize project CLAUDE.md"),
                ("login", "Log in to Anthropic account"),
                ("model", "Switch or inspect active model"),
                ("permissions", "Manage tool permissions"),
                ("plan", "Enter or review planning mode"),
                ("rename", "Rename current session"),
                ("review", "Review code changes"),
                ("status", "Show session and account status"),
            ];
            let terminal = [
                "add-dir",
                "artifacts",
                "autofix-pr",
                "background",
                "branch",
                "btw",
                "bug",
                "cd",
                "chrome",
                "copy",
                "diff",
                "exit",
                "export",
                "feedback",
                "hooks",
                "ide",
                "install-github-app",
                "install-slack-app",
                "keybindings",
                "logout",
                "memory",
                "mobile",
                "plugin",
                "privacy-settings",
                "release-notes",
                "remote-control",
                "resume",
                "rewind",
                "sandbox",
                "skills",
                "statusline",
                "subtask",
                "tasks",
                "teleport",
                "terminal-setup",
                "theme",
                "tui",
                "upgrade",
                "voice",
                "workflows",
            ];
            let mut out = Vec::with_capacity(live.len() + terminal.len());
            for (n, d) in live {
                out.push(builtin_item(n, d, false));
            }
            for n in terminal {
                out.push(builtin_item(n, "Interactive Claude CLI command", true));
            }
            out
        }
        AgentKind::Codex => {
            let live = [
                ("cd", "Change working directory"),
                ("clear", "Clear current conversation"),
                ("compact", "Compact conversation context"),
                ("copy", "Copy latest assistant response"),
                ("diff", "Show git diff"),
                ("exit", "Exit Codex session"),
                ("export", "Export conversation transcript"),
                ("fast", "Toggle fast execution mode"),
                ("feedback", "Send feedback"),
                ("fork", FORK_DESCRIPTION),
                ("init", "Initialize project instructions"),
                ("logout", "Log out of Codex"),
                ("mention", "Mention a file in context"),
                ("ps", "List background processes"),
                ("pwd", "Show current working directory"),
                ("raw", "Show raw output"),
                ("recap", "Summarize recent work"),
                ("rename", "Rename current session"),
                ("review", "Review code changes"),
                ("status", "Show session status"),
                ("stop", "Stop active turn"),
            ];
            let terminal = [
                "agents",
                "approve",
                "archive",
                "delete",
                "experimental",
                "goal",
                "hooks",
                "ide",
                "import",
                "keymap",
                "mcp",
                "memories",
                "model",
                "new",
                "permissions",
                "personality",
                "pets",
                "plan",
                "plugins",
                "resume",
                "side",
                "skills",
                "statusline",
                "subagents",
                "theme",
                "title",
                "usage",
                "vim",
            ];
            let mut out = Vec::with_capacity(live.len() + terminal.len());
            for (n, d) in live {
                out.push(builtin_item(n, d, false));
            }
            for n in terminal {
                out.push(builtin_item(n, "Interactive Codex CLI command", true));
            }
            out
        }
        AgentKind::Pi => vec![
            builtin_item("fork", FORK_DESCRIPTION, false),
            builtin_item("rename", "Rename current session", false),
        ],
        AgentKind::Cursor => vec![builtin_item("fork", FORK_DESCRIPTION, false)],
        AgentKind::Antigravity => {
            let live = [
                ("rename", "Rename current session"),
                ("fork", FORK_DESCRIPTION),
                ("compact", "Compact conversation context"),
                ("plan", "Plan complex multi-step work"),
                ("goal", "Run long-running autonomous goal"),
                ("schedule", "Schedule recurring agent task"),
                ("browser", "Inspect or interact via browser"),
                ("grill-me", "Interactive interview to align on a plan"),
                ("teamwork", "Coordinate a team of autonomous agents"),
                ("learn", "Analyze and remember codebase patterns"),
                ("boost", "Boost reasoning effort"),
            ];
            live.into_iter()
                .map(|(n, d)| builtin_item(n, d, false))
                .collect()
        }
    }
}
