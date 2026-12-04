# VPS Computer browser

The shared VPS Computer Chrome is a single long-lived browser on `DISPLAY=:12` that a session can drive when no desktop pane is docked. Users see its tabs in the same Chrome window Valentin uses himself, so the commands must open, navigate, read, and close tabs without ever closing a tab a person opened.

## Sub-features

- `browser-status` reports whether a browser is bound, which mode it is in, and how many tabs the session owns.
- `browser-tabs` lists open tabs with `target_id`, `url`, `title`, `active`, and a `human` marker.
- `browser-new-tab` opens a tab and returns the `target_id` needed to close it.
- `browser-navigate` points an existing tab at a URL.
- `browser-close-tab` closes one tab by `target_id`.
- `browser-human-safety` tabs marked `"human": true` stay open unless Valentin closes them.

## How to get to it (user POV)

- Multibot Desktop binds the pane with `Alt+A`.
- A session with no docked pane falls back to the shared VPS Computer Chrome on `127.0.0.1:9222`.
- A user on the VPS sees the same window, so any agent tab is visible and must be cleaned up.

## Driving it with multibotd

Preconditions:

- `systemctl --user is-active multibot-computer-chrome.service` prints `active`.
- `curl -fsS http://127.0.0.1:9222/json/version` returns a `webSocketDebuggerUrl`.
- `MULTIBOT_SESSION_ID` names the session doing the drive, and that session exists in `sessions list`.

- **Status.** Confirm the binding and mode. Run:

  ```sh
  ~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" status
  ```

  Expected: `{"result":"value","value":{"bound":true,"mode":"computer","tabs":0}}`. `mode` is `computer` for the shared Chrome, `docked` for a desktop pane, and `none` when neither is reachable.

- **List tabs before touching anything.** Run:

  ```sh
  ~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" tabs
  ```

  Expected: `{"result":"tabs","tabs":[...]}`. Record every `target_id` that already exists, and note which carry `"human":true`.

- **Open a tab.** Run:

  ```sh
  ~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" new-tab "https://example.com"
  ```

  Expected: `{"result":"value","value":{"target_id":"<id>","url":"https://example.com"}}`. Keep that `target_id`. An agent tab has no `human` key in the follow-up `tabs` listing.

- **Navigate it.** Run:

  ```sh
  ~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" navigate "https://example.org"
  ```

  Expected: success JSON, and a follow-up `tabs` listing shows the new URL on the same `target_id`.

- **Read the page.** Run:

  ```sh
  ~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" text
  ```

  Expected: the visible text of the driven page, proving the tab really loaded rather than only navigating.

- **Screenshot proof.** Run:

  ```sh
  RUN_ID=$(date +%Y%m%d-%H%M%S)
  mkdir -p "/tmp/multibot-proof-$RUN_ID"
  ~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" screenshot -o "/tmp/multibot-proof-$RUN_ID/browser.png"
  ```

  Expected: a written PNG path plus a non-empty image file.

- **Human-tab safety.** Run `tabs` again and confirm the tabs recorded in the baseline listing still carry `"human":true` and are still present. Do not close them.

- **Close your tab.** Run:

  ```sh
  ~/.multibot/multibotd browser --session "$MULTIBOT_SESSION_ID" close-tab <target_id>
  ```

  Expected: `{"result":"value","value":{"closed":"<target_id>"}}`, and a final `tabs` listing no longer contains that id while every human tab remains.

## Gotchas

- `--session` goes before the subcommand. `browser --session X status` works. `browser status --session X` fails with `Specify --session <id> or set MULTIBOT_SESSION_ID`, which reads like a missing session rather than misplaced flag.
- Without `--session` and without `MULTIBOT_SESSION_ID` in the environment, every browser command fails the same way. Export the id first.
- `status` reports `tabs: 0` while the window still shows tabs. The count is the session's own tab count, not the window's.
- A tab opened by a person has `"human": true`. An agent tab omits the key. Always close by the exact `target_id` you opened, never by index or title.
- Never run `pkill chrome` or restart the systemd unit to clean up. That closes Valentin's own browsing session.
- Driving a wrong `--session` id still reaches the same shared Chrome, so the tab is real and visible even when the id was a typo.
- If `mode` is `docked`, commands go to the desktop pane, not the shared Chrome. Say which mode you drove in the proof.
