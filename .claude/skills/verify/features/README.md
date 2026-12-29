# Multibot verification map

This directory is the maintained source for proving Multibot's user-facing behavior. Read this index before driving anything, then open the feature file for the surface you changed and follow it literally.

## Baseline preconditions

- Use the installed prebuilt daemon at `~/.multibot/multibotd`. Treat `~/.multibot/multibotd --version` as the version under test.
- Never compile or test Rust on the VPS. GitHub Actions builds and publishes every release; this box only runs shipped binaries.
- Fork a disposable `HOME` for any drive that writes state: `VERIFY_HOME=$(mktemp -d /tmp/multibot-verify-XXXXXX)`.
- For browser drives, `multibot-computer-chrome.service` is active and serving CDP on `DISPLAY=:12` at `127.0.0.1:9222`.
- For Windows drives, `~/.local/bin/lh status` reports the `laptop1` agent connected.
- `%APPDATA%\ZigShell` is read-only forever. It belongs to the legacy `multiprompt` app and no proof step writes to it.
- Never drive an instance this run did not start, and never point a write at Valentin's live hub.

## Driving conventions

- Start from the baseline preconditions unless the feature file says otherwise.
- Treat every command as literal. Keep quoted titles, ids, and flags unchanged.
- Put `--session <id>` before the `browser` subcommand. The parser reads options first.
- Prefer JSON output (`sessions list --json`, `browser ... status`) over scraping human text.
- Restore seeded state after a mutation. Cleanup removes scratch instances and tabs, never artifacts.

## Proof and skip reporting

- Capture the user action and the resulting state, not only the final screen.
- CLI proof includes the command, stdout, stderr, and exit code.
- Browser proof includes the JSON response and a screenshot saved with `screenshot -o <path>`.
- State proof includes a second read-only view of the stored value, such as the file on `laptop1` after a restart.
- Record the feature entry id and the entry point you used beside every artifact.
- Report an unreachable path with the attempted command and the unmet precondition. Never report a skipped entry point as verified through a different one.
- Keep artifacts in `/tmp/multibot-proof-$RUN_ID/`, or the session scratch folder, so cleanup cannot delete them.

## Feature entry contract

Each feature file opens with an H1 title and one paragraph of user-facing behavior, then exactly these four H2 sections in this order.

1. `Sub-features` lists short ids with one line each.
2. `How to get to it (user POV)` lists every entry point a user has.
3. `Driving it with <harness>` opens with `Preconditions:` and pairs each user action with an exact command and an observable result.
4. `Gotchas` lists traps that waste or invalidate a run.

Keep implementation detail out. Name only user paths, stable handles, commands, and observable proof.

## Features

- [Daemon stdio protocol](./daemon-stdio-protocol.md): isolated JSON-lines handshake, bad-request errors, and the daemon memory budget.
- [VPS Computer browser](./vps-computer-browser.md): shared Chrome tab control through `multibotd browser`, including human-tab safety.
- [Sessions and mentions](./sessions-and-mentions.md): session listing, cross-session mention delivery, and unread state.
- [Desktop updates and workspaces](./desktop-updates-and-workspaces.md): release assets and manifest checksums, Windows profile persistence, and legacy isolation.
- [Desktop Computer View](./computer-view.md): the pane's own SSH forward to the host's noVNC desktop, its scaled load, and its full teardown on close.
- [Live voice agent](./voice-agent.md): live voice call pill, deterministic `voice_turn` daemon round-trip, empty-prompt error, and daemon memory budget.
- [Subscription usage limits](./usage-limits.md): 5-hour and weekly quotas per account, the agent opt-in, and the Usage tab.
