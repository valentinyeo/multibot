# Daemon stdio protocol

The daemon speaks JSON lines in both directions. A client sends one request object per line and gets one response object per line back, so any change to request parsing, error reporting, or the memory cost of an idle daemon is provable from a terminal without a desktop app attached.

## Sub-features

- `stdio-handshake` a disposable instance answers `{"op":"list_sessions"}` with one `sessions` line.
- `stdio-bad-request` an unknown operation returns a structured `error` line naming the rejected variant, and the process keeps serving.
- `stdio-cli-versions` `{"op":"list_harnesses"}` answers at once, then a second `harnesses` line carries `cli_versions` once the background check finishes.
- `stdio-host-helper` `host_helper` requests are refused by default and answered once the daemon is started with `--enable-host-helper`.
- `stdio-host-bridge` a client that sends `host_helper_register` becomes reachable through `multibotd host-helper`, until its connection ends.
- `stdio-bridge-stream` `multibotd --bridge-stdio <machine>` on a server speaks this protocol with a daemon on a connected laptop, and a client whose `hello` sets `bridge_machines` gets the list of laptops.
- `stdio-project-dirs` `list_project_dirs` finds `~/projects`, `~/Documents/GitHub`, `~/GitHub`, and `~/source/repos`, and `MULTIBOT_PROJECTS_DIR` adds a folder and receives new projects.
- `stdio-proactive` `set_session_proactive` saves, updates and removes a chat's proactive schedule.
- `stdio-shell-home` a Shell started without a project (`~` or an empty folder) opens in the home folder.
- `stdio-version` the binary reports the version it was built from.
- `stdio-memory` an idle live daemon stays under 10 MB of resident memory.

## How to get to it (user POV)

- Run the installed daemon with a disposable profile in a terminal.
- Run `~/.multibot/multibotd --version`.
- Anyone who runs the app gets this path: Multibot Desktop talks to the daemon over exactly these lines.

## Driving it with multibotd

Preconditions:

- `~/.multibot/multibotd` is the installed release binary.
- No Rust build happens in this check. The binary is already compiled.
- A fresh `VERIFY_HOME` exists, so no write reaches the live profile.

- **Handshake.** Ask for the session list. Run:

  ```sh
  VERIFY_HOME=$(mktemp -d /tmp/multibot-verify-XXXXXX)
  printf '%s\n' '{"op":"list_sessions"}' | HOME="$VERIFY_HOME" timeout 5 ~/.multibot/multibotd --stdio
  ```

  Expected: exit code `0` and one line of stdout starting `{"event":"sessions","sessions":[`. Each element has `id`, `agent`, `title`, `cwd`, and `working`.

- **Bad request.** Send an operation that does not exist. Run:

  ```sh
  printf '%s\n' '{"op":"bogus_op"}' | HOME="$VERIFY_HOME" timeout 5 ~/.multibot/multibotd --stdio
  ```

  Expected: one line starting `{"event":"error","code":"bad_request",` whose `message` names the expected variants, and no panic on stderr.

- **Two requests, one process.** Send both lines into one instance. Run:

  ```sh
  printf '%s\n' '{"op":"list_sessions"}' '{"op":"bogus_op"}' | HOME="$VERIFY_HOME" timeout 5 ~/.multibot/multibotd --stdio
  ```

  Expected: two response lines and exit code `0`. The error line may arrive before the sessions line because responses are written as work completes.

- **CLI versions.** Ask a fresh profile for its harnesses. Run:

  ```sh
  { printf '%s\n' '{"op":"list_harnesses"}'; sleep 20; } | HOME="$VERIFY_HOME" MULTIBOT_DISABLE_HUB=1 MULTIBOT_DISABLE_CLI_AUTO_UPDATE=1 timeout 30 ~/.multibot/multibotd --stdio | grep -o '"cli_versions":.*'
  cat "$VERIFY_HOME/.multibot/cli-versions-cache.json"
  ```

  The `sleep` holds stdin open; the daemon exits at end of input and may drop the check. Expected: one `cli_versions` object naming each harness found on `PATH` with its `installed` version, plus `latest` for Codex and Pi when npm is reachable. The cache file holds the same versions. A second run answers from the cache in its only line. `MULTIBOT_DISABLE_CLI_VERSIONS=1` keeps the field absent on a fresh profile. Keep both variables in this command. Without `MULTIBOT_DISABLE_CLI_AUTO_UPDATE=1` a fresh profile runs `claude update`, `agy update`, and `npm install -g` on the host's real CLIs. Without `MULTIBOT_DISABLE_HUB=1` a hub left running by an earlier recipe answers instead, and it ignores the first variable.

- **Host helper.** Ask a default daemon, then an enabled one. Run:

  ```sh
  REQUEST='{"op":"host_helper","id":"h1","command":{"cmd":"status"}}'
  printf '%s\n' "$REQUEST" | HOME="$VERIFY_HOME" MULTIBOT_DISABLE_HUB=1 timeout 5 ~/.multibot/multibotd --stdio
  printf '%s\n' "$REQUEST" | HOME="$VERIFY_HOME" MULTIBOT_DISABLE_HUB=1 timeout 5 ~/.multibot/multibotd --stdio --enable-host-helper
  ```

  Expected: the first run prints `"event":"host_helper_result"` with `"ok":false` and `host helper is disabled on this daemon`. The second prints `"ok":true` with `hostname`, `os`, `daemon_version`, `pid`, and `uptime_secs`. A shared hub that is already running keeps the setting it started with, so the drive turns the hub off.

- **Host bridge.** Play the laptop on a disposable hub, then call it the way an agent does. Run:

  ```sh
  mkfifo "$VERIFY_HOME/laptop"
  HOME="$VERIFY_HOME" MULTIBOT_HUB_IDLE_MS=2000 ~/.multibot/multibotd --stdio <"$VERIFY_HOME/laptop" >"$VERIFY_HOME/calls" &
  exec 9>"$VERIFY_HOME/laptop"
  echo '{"op":"host_helper_register","machine":"PROOF","os":"windows","arch":"x86_64","daemon_version":"0"}' >&9
  sleep 1
  HOME="$VERIFY_HOME" ~/.multibot/multibotd host-helper machines
  HOME="$VERIFY_HOME" ~/.multibot/multibotd host-helper status --machine proof >"$VERIFY_HOME/answer" &
  CALLER=$!
  sleep 1
  ID=$(grep -o '"host_helper_call","id":"[^"]*' "$VERIFY_HOME/calls" | cut -d'"' -f6)
  echo "{\"op\":\"host_helper_reply\",\"id\":\"$ID\",\"ok\":true,\"data\":{\"pid\":7}}" >&9
  wait "$CALLER"; echo "exit $?"; cat "$VERIFY_HOME/answer"
  exec 9>&-
  sleep 1
  HOME="$VERIFY_HOME" ~/.multibot/multibotd host-helper machines
  ```

  Expected: one machine named `proof`, then `exit 0` with `{"ok":true,"data":{"pid":7},"error":null}`, then `[]` once the laptop's input closed.

- **Bridge stream.** Play the laptop again, and open a session with it the way a remote client does. Run:

  ```sh
  mkfifo "$VERIFY_HOME/laptop2" "$VERIFY_HOME/client"
  HOME="$VERIFY_HOME" MULTIBOT_HUB_IDLE_MS=2000 ~/.multibot/multibotd --stdio <"$VERIFY_HOME/laptop2" >"$VERIFY_HOME/frames" &
  exec 9>"$VERIFY_HOME/laptop2"
  echo '{"op":"hello","client_version":"0","bridge_machines":true}' >&9
  echo '{"op":"host_helper_register","machine":"PROOF","os":"windows","arch":"x86_64","daemon_version":"0"}' >&9
  sleep 1
  HOME="$VERIFY_HOME" ~/.multibot/multibotd --bridge-stdio nobody; echo "exit $?"
  HOME="$VERIFY_HOME" ~/.multibot/multibotd --bridge-stdio proof <"$VERIFY_HOME/client" >"$VERIFY_HOME/answer2" &
  CLIENT=$!
  exec 8>"$VERIFY_HOME/client"
  echo '{"op":"ping","nonce":1}' >&8
  sleep 1
  ID=$(grep -o '"bridge_stream_open","channel_id":"[^"]*' "$VERIFY_HOME/frames" | cut -d'"' -f6)
  echo "{\"op\":\"bridge_stream_data\",\"channel_id\":\"$ID\",\"line\":\"pong\"}" >&9
  sleep 1
  exec 9>&-
  wait "$CLIENT"; echo "exit $?"; cat "$VERIFY_HOME/answer2" "$VERIFY_HOME/frames"
  exec 8>&-
  ```

  Expected: `nobody` fails with `No connected machine is called nobody` and `exit 1`. The client prints `pong` and ends with `exit 0` once the laptop's input closed, while its own input is still open. `frames` holds an empty `bridge_machines`, one with `proof`, a `bridge_stream_open`, and a `bridge_stream_data` whose `line` is the ping.

- **Project folders.** List, then create, with a chosen projects folder. Run:

  ```sh
  mkdir -p "$VERIFY_HOME/Documents/GitHub/windows-stuff" "$VERIFY_HOME/Stuff/plain"
  { printf '%s\n' '{"op":"list_project_dirs"}'; sleep 1; printf '%s\n' '{"op":"create_project_dir","name":"fresh"}'; sleep 1; } | \
    HOME="$VERIFY_HOME" MULTIBOT_DISABLE_HUB=1 MULTIBOT_DISABLE_GH_REPOS=1 MULTIBOT_PROJECTS_DIR='~/Stuff' \
    timeout 5 ~/.multibot/multibotd --stdio
  ```

  Expected: the first `project_dirs` line names `Documents/GitHub/windows-stuff`, `Stuff`, and `Stuff/plain`. Then `project_dir_ready` carries a path ending in `Stuff/fresh`, and `$VERIFY_HOME/projects` does not exist. A shared hub that is already running keeps the folder it started with, so the drive turns the hub off.

- **Proactive schedule.** Turn it on, then off, for a made-up chat. `run_now` stays off so no agent starts. Run:

  ```sh
  ON='{"op":"set_session_proactive","session_id":"verify-proactive","agent":"claude","proactive":{"enabled":true,"interval_mins":60,"goal":"Watch CI"}}'
  OFF='{"op":"set_session_proactive","session_id":"verify-proactive","agent":"claude"}'
  printf '%s\n' "$ON" | HOME="$VERIFY_HOME" MULTIBOT_DISABLE_HUB=1 timeout 5 ~/.multibot/multibotd --stdio
  cat "$VERIFY_HOME/.multibot/proactive/verify-proactive.json"
  printf '%s\n' "$OFF" | HOME="$VERIFY_HOME" MULTIBOT_DISABLE_HUB=1 timeout 5 ~/.multibot/multibotd --stdio
  ls "$VERIFY_HOME/.multibot/proactive/"
  ```

  Expected: the first run prints `"event":"session_updated"` with a `proactive` object that carries `next_run_ms`, and the file holds the same values. The second prints `session_updated` without `proactive`, and only a `.json.lock` file is left. With `"agent":"shell"` the reply is an `error` with code `proactive_unsupported`.

- **Version.** Run:

  ```sh
  ~/.multibot/multibotd --version
  ```

  Expected: `multibotd <semver>`, matching the release tag published by CI.

- **Memory budget.** Run:

  ```sh
  sleep 30 && ps -o pid,rss,comm -C multibotd
  ```

  Expected: every `multibotd` row shows `rss` below `10240` KB. The idle live hub measured `5548` KB at `0.1.560`.

- **Proof.** Save the transcript. Run:

  ```sh
  RUN_ID=$(date +%Y%m%d-%H%M%S)
  mkdir -p "/tmp/multibot-proof-$RUN_ID"
  printf '%s\n' '{"op":"list_sessions"}' | HOME="$VERIFY_HOME" \
    timeout 5 ~/.multibot/multibotd --stdio > "/tmp/multibot-proof-$RUN_ID/stdio.jsonl" 2>&1
  echo "exit=$?" >> "/tmp/multibot-proof-$RUN_ID/stdio.jsonl"
  ```

  Expected: the file holds the request output and the exit code line.

- **Shell without a project.** Start a Shell on a private tmux server, then end it. Run:

  ```sh
  printf '%s\n' '{"op":"spawn_session","agent":"shell","cwd":"~"}' | HOME="${VERIFY_HOME:?}" TMUX_TMPDIR="${VERIFY_HOME:?}" MULTIBOT_DISABLE_HUB=1 timeout 5 env -u TMUX ~/.multibot/multibotd --stdio
  TMUX_TMPDIR="${VERIFY_HOME:?}" env -u TMUX tmux kill-session -t "=<id from session_spawned>"
  ```

  Expected: a `session_spawned` line whose `cwd` is `$VERIFY_HOME`. Version `0.1.875` and older answer `invalid_cwd`.

## Gotchas

- A disposable `HOME` isolates writes, not reads. Session discovery also walks host tmux panes, so `list_sessions` under `VERIFY_HOME` still lists Valentin's live sessions. Never act on an id you did not create.
- The installed binary tries the shared hub socket before falling back to direct stdio and prints `Shared hub unavailable, using direct stdio` on stderr. That is the expected isolated path.
- Response order is not request order. Match on `event`, never on line position.
- `--stdio` is accepted but not required. Any unrecognized argument still lands in stdio mode, so a typo in a flag will not fail loudly.
- `timeout 5` is the teardown. Without it the daemon waits on stdin forever and the run looks hung.
- `ps -o rss` reports kilobytes. `10240` KB is the 10 MB budget; `10` would be the wrong unit.
