# Live voice agent

A user can start a live voice call from anywhere in Multibot Desktop with `Ctrl+K` then `Start / End Voice Call` (or `Alt+Shift+V`), then talk through a floating secondary conversation pill that stays above whichever session is open. Switching sessions does not drop the call, spoken replies can be interrupted mid-sentence, and a user can route an instruction or a spoken summary back into any session while keeping the live chat untouched.

## Sub-features

- `voice-turn-stdio` an isolated daemon accepts `{"op":"voice_turn","request_id":"...","target_session_id":"...","prompt":"..."}` and returns one `voice_turn_reply` line without touching any live session queue.
- `voice-turn-empty-error` an empty prompt returns a clean `voice_turn_reply` with a non-empty `error` and the daemon keeps serving.
- `voice-turn-memory` the daemon stays under 10 MB RSS (`< 10240` KB) after handling a voice turn.
- `voice-turn-warm-worker` on a host with `claude` and no `MULTIBOT_VOICE_TURN_CMD`, the first voice turn starts one `claude --print --input-format stream-json ... --strict-mcp-config` child with `--tools Read,Grep,Glob,WebSearch,WebFetch` and `--allowedTools Read,Grep,Glob,WebSearch,WebFetch` in the session's project folder, later turns of the same call reuse it, a changed `cwd`, `model` or `effort` replaces it, and it is gone 90 seconds after the last turn. No such child exists before the first turn.
- `voice-turn-read-only` optional `cwd`, `model` (`opus`, `sonnet`, `haiku`) and `effort` (`low`, `medium`, `high`) fields pick where and how the agent reads. Missing or unknown values fall back to the home folder, `opus` and `medium`. The agent can read local files and search the web (`WebSearch`, `WebFetch`), but never write files or run shell commands.
- `voice-turn-vision` an optional `images` list (`media_type`, `data_base64`, optional `label`) shows the voice agent up to 2 screenshots, newest first, staged in the main chat composer or shown in its last 6 messages. The daemon passes PNG, JPEG, WebP and GIF to Claude as image blocks and drops anything else. Agents that only take text are told the screenshots are missing.
- `voice-call-turn-taking` a thinking pause does not end the user's turn. Call settings -> `Turn pause` cycles `Balanced`, `Patient`, `Snappy`. A fragment that stops on a word like "and" is held and joined with the next words, or sent after 2.2 seconds of silence. A lone "um" is ignored, and a `[[WAIT]]` reply keeps the call listening without speaking.
- `voice-call-barge-in` talking over a spoken reply stops it. The microphone gate follows the loudness the speaker is playing, so about 120 ms of speech interrupts on headphones or in a pause of the reply, with dips of up to 40 ms inside a word allowed. Over laptop speakers the voice must be louder than the echo, which can take a few syllables. A reply that arrives while the user is talking stays in the drawer and is not spoken.
- `voice-call-model` the call settings popover has a `Voice brain` button that switches between `Opus 5.6 Medium` and `Sonnet 5.6 Low`, and the choice survives a restart.
- `voice-transcript-save` an isolated daemon accepts `save_voice_transcript`, writes `~/.multibot/voice-calls/<session_id>/<saved_at_ms>-<transcript_id>.jsonl` plus `pending-fyi.json`, returns one `voice_transcript_saved` line, and starts no agent. The next human `send_prompt` carries the transcript once.
- `voice-call-desktop` on Windows (`laptop1`), starting a voice call (`Ctrl+K` -> `Start / End Voice Call` or `Alt+Shift+V`) mounts the floating pill, keeps 0% NVIDIA GPU (`last-gpu.txt`), and leaves zero idle background work after hang-up.

## How to get to it (user POV)

- Press `Ctrl+K` and run `Start / End Voice Call`.
- Press `Alt+Shift+V` from any Multibot Desktop window.
- Over the daemon protocol directly (`multibotd --stdio`) for deterministic server-side voice-turn proof.

## Driving it with multibotd and lh

Preconditions:

- `~/.multibot/multibotd` is the installed release binary with `voice_turn` support.
- A fresh `VERIFY_HOME` exists, so no write reaches the live profile.
- `~/.local/bin/lh status` reports the `laptop1` agent connected for the Windows checks.

- **Deterministic voice turn round-trip.** Override the agent command so no paid or live LLM call runs, then send one request through an isolated daemon. Run:

  ```sh
  VERIFY_HOME=$(mktemp -d /tmp/multibot-verify-XXXXXX)
  printf '%s\n' '{"op":"voice_turn","request_id":"v1","target_session_id":"s1","prompt":"status"}' | \
    HOME="$VERIFY_HOME" MULTIBOT_VOICE_TURN_CMD="/bin/echo" \
    timeout 5 ~/.multibot/multibotd --stdio
  ```

  Expected: exit code `0` and one line of stdout matching `{"event":"voice_turn_reply","request_id":"v1","reply":"status"}`. Nothing is queued into any live session.

- **Empty prompt is rejected cleanly.** Send a whitespace-only prompt into the same disposable profile. Run:

  ```sh
  printf '%s\n' '{"op":"voice_turn","request_id":"v2","target_session_id":"s1","prompt":"   "}' | \
    HOME="$VERIFY_HOME" MULTIBOT_VOICE_TURN_CMD="/bin/echo" \
    timeout 5 ~/.multibot/multibotd --stdio
  ```

  Expected: one `voice_turn_reply` line for `request_id` `v2` with `"error":"Voice turn prompt is empty."`, no panic on stderr, and the process still exits `0` cleanly.

- **Silent transcript save.** Run:

  ```sh
  printf '%s\n' '{"op":"save_voice_transcript","session_id":"s1","session_title":"T","turns":[{"role":"user","text":"hello"}]}' | \
    MULTIBOT_DISABLE_HUB=1 HOME="$VERIFY_HOME" timeout 5 ~/.multibot/multibotd --stdio
  ls "$VERIFY_HOME/.multibot/voice-calls/s1"
  ```

  Expected: one `voice_transcript_saved` line with `"turn_count":1`, no `send_accepted` or `prompt_status`, and one `.jsonl` file next to `pending-fyi.json`.

- **Live daemon memory budget.** A voice turn must not grow the daemon past its budget. Run:

  ```sh
  ps -o pid,rss,comm -C multibotd
  ```

  Expected: every `multibotd` row shows `rss` below `10240` KB after handling a voice turn.

- **Warm Claude worker starts lazily and is reaped.** Uses the host's Claude subscription (two short Opus turns), so run it only when proving a change to `voice_turn.rs`. Run:

  ```sh
  warm() { pgrep -af 'input-format stream-json.*strict-mcp-config' >&2 || echo "$1" >&2; }
  warm "no warm worker"
  { printf '%s\n' '{"op":"voice_turn","request_id":"w1","target_session_id":"s1","prompt":"Say ok."}'; sleep 8
    printf '%s\n' '{"op":"voice_turn","request_id":"w2","target_session_id":"s1","prompt":"Say ok again."}'; sleep 5
    warm "MISSING"; sleep 95; warm "reaped"; } | \
    CLAUDE_CONFIG_DIR="$HOME/.claude" HOME="$VERIFY_HOME" PATH="$HOME/.local/bin:$PATH" \
    timeout 120 ~/.multibot/multibotd --stdio
  ```

  `CLAUDE_CONFIG_DIR` keeps Claude's login while the disposable `HOME` keeps the daemon off the live hub. The `warm` checks print to stderr so they never reach the daemon's stdin.

  Expected: `no warm worker` first, two `voice_turn_reply` lines without `error`, exactly one warm worker PID listed between the turns, and `reaped` at the end.

- **Voice agent sees a screenshot.** Uses one short turn of the host's Claude subscription, and needs a daemon with `MBRU-550`. Set `PNG` to a real screenshot under 2 MB whose content you know. Run:

  ```sh
  python3 -c 'import base64,json,sys; print(json.dumps({"op":"voice_turn","request_id":"i1","target_session_id":"s1","prompt":"In one sentence, what does the attached screenshot show?","images":[{"media_type":"image/png","data_base64":base64.b64encode(open(sys.argv[1],"rb").read()).decode()}]}))' "$PNG" > "$VERIFY_HOME/vision.jsonl"
  { cat "$VERIFY_HOME/vision.jsonl"; sleep 30; } | \
    MULTIBOT_DISABLE_HUB=1 CLAUDE_CONFIG_DIR="$HOME/.claude" HOME="$VERIFY_HOME" PATH="$HOME/.local/bin:$PATH" \
    timeout 45 ~/.multibot/multibotd --stdio
  ```

  Expected: one `voice_turn_reply` line for `i1` without `error`, whose `reply` names something only visible in the screenshot. A daemon older than `MBRU-550` ignores `images` and says it sees none.

- **Windows desktop keeps off NVIDIA and leaves no idle work.** On `laptop1`, start a call through `Alt+Shift+V`, confirm the floating pill appears above the chat, switch sessions while the call stays up, then hang up. Read the processes and GPU choice:

  ```sh
  ~/.local/bin/lh shell 'Get-Process multibot -ErrorAction SilentlyContinue | Select-Object Id,ProcessName'
  ~/.local/bin/lh shell 'Get-Content "$env:APPDATA\Multibot\last-gpu.txt"'
  ```

  Expected: one `multibot` process, `last-gpu.txt` names a non-NVIDIA adapter (or Windows WARP) with no NVIDIA mention, and after hang-up no voice capture, playback, or turn task remains running.

- **Legacy profile stays untouched.** Confirm no voice-call write reached the legacy app. Run:

  ```sh
  ~/.local/bin/lh shell 'Get-ChildItem "$env:APPDATA\ZigShell" -ErrorAction SilentlyContinue | Select-Object Name,LastWriteTime'
  ```

  Expected: no file timestamp changes from the voice-call drive. Every write lands under `%APPDATA%\Multibot`.

- **Proof.** Save the transcript. Run:

  ```sh
  RUN_ID=$(date +%Y%m%d-%H%M%S)
  mkdir -p "/tmp/multibot-proof-$RUN_ID"
  printf '%s\n' '{"op":"voice_turn","request_id":"v1","target_session_id":"s1","prompt":"status"}' | \
    HOME="$VERIFY_HOME" MULTIBOT_VOICE_TURN_CMD="/bin/echo" \
    timeout 5 ~/.multibot/multibotd --stdio > "/tmp/multibot-proof-$RUN_ID/voice-agent.jsonl" 2>&1
  echo "exit=$?" >> "/tmp/multibot-proof-$RUN_ID/voice-agent.jsonl"
  ```

  Expected: `/tmp/multibot-proof-$RUN_ID/voice-agent.jsonl` holds the `voice_turn_reply` line and the `exit=0` line.

## Gotchas

- Using `MULTIBOT_VOICE_TURN_CMD="/bin/echo"` avoids paid or live LLM calls during automated verification while exercising the full daemon `VoiceTurn` path; `MULTIBOT_VOICE_TURN_CMD` splits on whitespace without shell quoting, so do not pass quoted shell snippets.
- Older installed `multibotd` versions predating `MBRU-467` reject `"op":"voice_turn"` with `bad_request`; download the matching release artifact from GitHub Releases or confirm `~/.multibot/multibotd --version` includes `MBRU-467` before running the check.
- Live audio capture and playback require a Windows microphone and Deepgram/Cohere key; on Linux CI only the deterministic `DuplexProcessor` and UI journey tests run.
- Never write to `%APPDATA%\ZigShell`. It belongs to the legacy `multiprompt` app and stays read-only forever.
