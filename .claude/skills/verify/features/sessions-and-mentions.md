# Sessions and mentions

Every running chat, terminal, and background runner reports itself to the daemon, and any of them can address another by name or id. A user sees the result as a message that arrives in the target chat together with an unread and mention mark in the sidebar, so both the delivery and the visible mark need proof when either side changes.

## Sub-features

- `sessions-list` prints every live session with title, id, agent, working directory, and working state.
- `sessions-list-json` returns the same list as JSON for exact assertions.
- `sessions-send` delivers a message from one session to a named session or id.
- `sessions-laptops` lists and messages the chats of a Windows laptop that is connected to this server.
- `sessions-windows` runs `sessions list` and `sessions send` on the laptop itself, for its own chats and those on the servers.
- `sessions-envelope` the target receives the message wrapped with the sender name and a bounded chain depth.
- `sessions-mention-mark` the desktop sidebar shows unread and mention state for a session that received a message.
- `fold-old-updates` with `fold_old_background_updates` on (the default), an old short reply to an automated message shows as one `Background update` line once a newer reply arrives. The newest reply, answers to a person, problems and questions stay open.
- `queued-keyboard` with messages waiting in the queue, `Up` in an empty composer selects the bottom queued message, then the ones above it, then the chat. `Enter` edits the selected one, `Ctrl+Enter` sends it now, `Delete` removes it, `Esc` returns to the composer.

## How to get to it (user POV)

- Read the list in the desktop sidebar, or run `~/.multibot/multibotd sessions list` in a terminal.
- Type a message in one Multibot chat and address another session by name.
- Watch the sidebar blue dot appear on the chat that received the message.
- While a chat is working, send it two messages so they queue, then press `Up` and act on them with the keyboard. Desktop only.
- Send a chat two messages with `sessions send` and wait for both replies. The first reply folds; click its line to open it and Collapse update to close it. Turn folding off in Settings, General, or from `Ctrl+K`.
- On Windows, the sidebar and inbox are reachable with `Alt+I` and with `Ctrl+K` in Multibot Desktop.

## Driving it with multibotd

Preconditions:

- `~/.multibot/multibotd sessions list` returns at least two rows, so there is a real sender and a real target.
- The desktop app is running, because `sessions send` needs a live session socket.
- You own both sessions or have Valentin's word that a test message into one of them is fine. Never message a session that belongs to a client or another run.

- **List sessions.** Run:

  ```sh
  ~/.multibot/multibotd sessions list
  ```

  Expected: tab-separated rows of `title`, `id`, `agent`, `cwd`, and `working` or `idle`.

- **List with exact fields.** Run:

  ```sh
  ~/.multibot/multibotd sessions list --json
  ```

  Expected: a JSON array where each element carries `id`, `agent`, `title`, `cwd`, `working`, `last_assistant_preview`, `needs_attention`, and `archived`.

- **Deliver a mention.** Run:

  ```sh
  ~/.multibot/multibotd sessions send <target-name-or-id> "verify run $RUN_ID: mention delivery check"
  ```

  Expected: exit code `0` and one delivery detail line on stdout. On the target side the chat receives a message beginning `[Message from <sender>]:` and ending with the bounded depth footer.

- **Reach a connected laptop.** Run:

  ```sh
  ~/.multibot/multibotd host-helper machines --plain
  ~/.multibot/multibotd sessions list | grep "$(~/.multibot/multibotd host-helper machines --plain | head -n 1):"
  ~/.multibot/multibotd sessions send <machine>:<id> "verify run $RUN_ID: laptop delivery check"
  ```

  Expected: the laptop's chats are listed as `<machine>:<id>`, and the send prints one delivery detail line. A name that is not connected fails with `Laptop '<machine>' is not connected to this server`.

- **Reach a server from the laptop.** Run:

  ```sh
  ~/.local/bin/lh shell '& "$env:LOCALAPPDATA\Multibot\multibotd.exe" sessions list'
  ```

  Expected: the laptop's own chats have a bare id, and server chats have ids such as `VPS Contabo:<id>`. The command returns and never waits for input.

- **Confirm the arrival in the target.** Read the target's newest history entry read-only:

  ```sh
  ~/.multibot/multibotd sessions list --json | head -c 400
  ```

  Then check the target session's own record with `read_history` over the isolated instance or read the target chat on screen. Expected: the text you sent is the newest inbound message and the sender is named.

- **Confirm the visible mark on Windows.** Use the desktop harness on `laptop1` and keep the screenshot it writes:

  ```sh
  ~/.local/bin/lh shell 'pwsh -NoProfile -File scripts/verify-windows-ui.ps1 -Exe "$env:USERPROFILE\AppData\Local\Multibot\multibot.exe" -EvidenceDir "$env:TEMP\multibot-ui"'
  ```

  Expected: `result.json` reports `"pass": true` and the `inbox` step writes `04-inbox.png`. The blue dot appears only on sessions with unread messages.

- **Proof.** Save the listing and the send transcript.

  ```sh
  RUN_ID=$(date +%Y%m%d-%H%M%S)
  mkdir -p "/tmp/multibot-proof-$RUN_ID"
  ~/.multibot/multibotd sessions list > "/tmp/multibot-proof-$RUN_ID/sessions.txt" 2>&1
  ~/.multibot/multibotd sessions send <target-name-or-id> "verify run $RUN_ID" \
    >> "/tmp/multibot-proof-$RUN_ID/sessions.txt" 2>&1
  echo "exit=$?" >> "/tmp/multibot-proof-$RUN_ID/sessions.txt"
  ```

  Expected: the file shows the target row before the send and the send detail after it.

## Gotchas

- `sessions list` exits with `No running multibotd session socket; connect Multibot first` when the desktop is closed. That is a missing precondition, not a failed delivery.
- Laptop chats are missing from the list while Multi Bot is closed on the laptop, its local chats are turned off, or its version predates this feature. The list waits at most three seconds for a laptop.
- A title that matches more than one session is ambiguous. Send to the full `id` when two chats share a name.
- Sending to yourself is allowed and proves nothing. Pick a different target.
- The chain is bounded. A message beyond the depth limit is refused rather than delivered, so do not use a deep reply chain as evidence of first-hop delivery.
- Never use `sessions send` to reach a client, another operator's chat, or a session you were not given. Post the proof from a session you own.
- The Windows harness launches `multibot.exe`, so it needs an interactive Windows desktop, not a headless service session.
- The open chat keeps its blue dot while the Multibot window is in the background. Focus the window to clear it.
- A blue dot alone is not delivery proof and a delivery line alone is not unread proof. Capture both when the change touches either side.
