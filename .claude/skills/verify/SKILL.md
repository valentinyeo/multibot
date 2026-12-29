---
name: verify
description: "Drive the live prebuilt Multibot daemon (multibotd) and Windows desktop app (multibot.exe) the way a user does and capture reproducible proof artifacts without running local Rust builds on the VPS."
---

# Verify Multibot

Prove a Multibot change works the way a user touches it: the installed prebuilt daemon, the shared VPS Computer Chrome, and the Windows desktop app on `laptop1`. Proof is a command you ran against a shipped artifact plus the state change it produced. A green unit test suite is not proof, and no step here compiles or tests Rust on the VPS because GitHub Actions builds every release.

Read [features/README.md](features/README.md) before your first drive.

## Launch

Pick the surface your change touches. Never compile locally, on this VPS or any other.

- **Installed prebuilt daemon (VPS).** The release binary already runs as Valentin's live hub. Check its version, do not reinstall it.

  ```sh
  ~/.multibot/multibotd --version
  ```

- **Isolated daemon for protocol and session tests.** Fork a disposable `HOME` so nothing you do reaches Valentin's live sessions, queues, or history.

  ```sh
  VERIFY_HOME=$(mktemp -d /tmp/multibot-verify-XXXXXX)
  printf '%s\n' '{"op":"list_sessions"}' | HOME="$VERIFY_HOME" timeout 5 ~/.multibot/multibotd --stdio
  ```

  Ready when the first JSON line lands on stdout. `timeout` is the teardown: the process exits on its own and leaves nothing running.

- **Release asset instead of the installed binary.** Download the published zip into a temporary directory when you need the exact commit under test.

  ```sh
  RUN_ID=$(date +%Y%m%d-%H%M%S)
  mkdir -p "/tmp/multibot-$RUN_ID"
  gh release download <tag> --repo valentinyeo/multibot \
    --pattern 'multibot-windows-x64.zip' --pattern 'SHA256SUMS.txt' \
    --pattern 'update-manifest.json' --dir "/tmp/multibot-$RUN_ID"
  (cd "/tmp/multibot-$RUN_ID" && sha256sum -c <(grep 'multibot-windows-x64.zip' SHA256SUMS.txt))
  ```

  Ready when `sha256sum -c` prints `OK` for the zip.

- **VPS Computer Chrome.** The shared browser the daemon drives on `DISPLAY=:12`. Confirm the unit is up and the debug port answers before any browser feature.

  ```sh
  systemctl --user is-active multibot-computer-chrome.service
  curl -fsS http://127.0.0.1:9222/json/version
  ```

  Ready when the unit prints `active` and the JSON has a `webSocketDebuggerUrl`.

- **Windows desktop app on `laptop1`.** Drive it through `lh`. Read-only checks are always safe. Upgrading is allowed only from a published GitHub Release zip whose SHA-256 matches `update-manifest.json`, and only after copying the current `%APPDATA%\Multibot` aside. Never touch `%APPDATA%\ZigShell`, which belongs to the legacy `multiprompt` app.

  ```sh
  ~/.local/bin/lh status
  ~/.local/bin/lh shell 'Get-Process multibot -ErrorAction SilentlyContinue | Select-Object Id,ProcessName'
  ```

  Ready when `lh status` reports the agent connected.

## Doctor

One read-only pass that answers "is this instance worth driving?". Run it first whenever anything looks off.

```sh
~/.multibot/multibotd --version
~/.multibot/multibotd sessions list | head -n 5
ps -o pid,rss,comm -C multibotd
~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" status
```

Expected: a `multibotd <version>` line, up to five session rows, a `multibotd` RSS column under `10240` KB (10 MB), and a JSON `status` with `"bound": true` and a `mode` of `computer`, `docked`, or `none`. Treat `No running multibotd session socket; connect Multibot first` as "the desktop is not running here", not as a product failure.

## Drive

The feature map is the maintained source. Read [features/README.md](features/README.md), pick the entry covering your change, and follow it as written.

- [Daemon stdio protocol](features/daemon-stdio-protocol.md): JSON-lines handshake, bad-request errors, daemon RSS budget.
- [VPS Computer browser](features/vps-computer-browser.md): `browser status`, `tabs`, `new-tab`, `navigate`, `close-tab`, human-tab safety.
- [Sessions and mentions](features/sessions-and-mentions.md): `sessions list`, `sessions send`, unread and mention state.
- [Desktop updates and workspaces](features/desktop-updates-and-workspaces.md): release assets, manifest checksums, `laptop1` profile persistence, legacy isolation.
- [Desktop Computer View](features/computer-view.md): the pane's own SSH forward to the host's noVNC desktop, its scaled load, and its full teardown.
- [Live voice agent](features/voice-agent.md): `Alt+Shift+V` or header voice call, the floating pill, deterministic `voice_turn` round-trip, and the memory budget.
- [Subscription usage limits](features/usage-limits.md): `multibotd usage-limits`, its opt-in gate, `get_usage_limits`, and the desktop Usage tab.

The commands each recipe uses, in the order you will reach for them:

```sh
VERIFY_HOME=$(mktemp -d /tmp/multibot-verify-XXXXXX)
printf '%s\n' '{"op":"list_sessions"}' | HOME="$VERIFY_HOME" timeout 5 ~/.multibot/multibotd --stdio
HOME="$VERIFY_HOME" timeout 5 ~/.multibot/multibotd --stdio

~/.multibot/multibotd sessions list
~/.multibot/multibotd sessions list --json
~/.multibot/multibotd sessions send <target-name-or-id> "<message>"

~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" status
~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" tabs
~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" new-tab "https://example.com"
~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" navigate "https://example.com"
~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" close-tab <target_id>

~/.local/bin/lh shell 'Get-Content "$env:APPDATA\Multibot\workspaces.json"'

ss -ltnp | grep -E '127.0.0.1:(5900|6080)'
curl -fsSI http://127.0.0.1:6080/vnc.html | head -n 1

~/.local/bin/lh shell 'Get-CimInstance Win32_Process -Filter "Name=''ssh.exe''" | Select-Object ProcessId,CommandLine'
~/.local/bin/lh shell 'Get-Process msedgewebview2 -ErrorAction SilentlyContinue | Select-Object Id,ProcessName'
~/.local/bin/lh shell 'Get-Content "$env:APPDATA\Multibot\last-gpu.txt"'
```

Every `browser` call takes `--session <id>` before the subcommand. `new-tab` returns the `target_id` you pass to `close-tab`.

## Evidence

Write proof to a run directory outside the repo so cleanup cannot eat it.

```sh
RUN_ID=$(date +%Y%m%d-%H%M%S)
mkdir -p "/tmp/multibot-proof-$RUN_ID"
```

Capture for every claim:

- the literal command you ran;
- stdout and stderr;
- the exit code;
- the observable state change, meaning the JSON field, the file diff, the RSS number, or the new tab set;
- for UI changes, a screenshot URL from the shared browser (`browser --session <id> screenshot -o <path>`) or a `laptop1` capture.

Record the feature file and entry point you drove next to each artifact. A proof that drives one convenient entry while the map lists others is incomplete. Report an unreachable path with the command you tried and the precondition that failed, and never report it as verified through a different entry.

## Cleanup

Remove only what this run created.

```sh
rm -rf "$VERIFY_HOME"
~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" close-tab <target_id>
```

- Close every browser tab this run opened, using the `target_id` returned by `new-tab`. Leave tabs returned with `"human": true` alone.
- Never kill Valentin's live hub daemon, never stop `multibot-computer-chrome.service`, never archive or interrupt a live session, and never delete `/tmp/multibot-proof-*`.

## Gotchas

- `browser status` without `--session` or `MULTIBOT_SESSION_ID` fails with `Specify --session <id> or set MULTIBOT_SESSION_ID`. Put the flag before the subcommand: `browser --session X status` works, `browser status --session X` does not.
- A disposable `HOME` isolates writes, not reads. Session discovery also walks host tmux panes, so `list_sessions` under an isolated `HOME` still shows Valentin's live sessions. Only touch the ids you created.
- `--stdio` on an installed binary still tries the shared hub socket first. It falls back to direct stdio and prints a warning to stderr; that fallback is healthy, not a failure.
- `sessions send` fails with `No running multibotd session socket; connect Multibot first` when the desktop is closed. Prove mentions with the desktop running, not by pointing at a stale record.
- `ps -o rss` reports kilobytes, so the 10 MB budget is `10240`. The idle daemon measured `5548` KB at version `0.1.560`.
- Do not run CI checks here. The repo gate at `scripts/verify.sh` exits on this VPS unless `CI=true`, by design.
