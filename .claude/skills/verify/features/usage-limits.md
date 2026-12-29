# Subscription usage limits

Multibot shows how much of each Claude, Codex and Antigravity subscription is left in the 5-hour and weekly windows. Hosts signed in to the same account share one row. Agents can read the same numbers from a terminal, but only after the user allows it.

## Sub-features

- `usage-cli-gate` `multibotd usage-limits` refuses until agents are allowed.
- `usage-cli-report` once allowed, or with `--force`, it prints a table, or JSON with `--json`.
- `usage-wire` `{"op":"get_usage_limits"}` answers with a `usage_limits` line, and `set_agent_usage_limits_visible` flips the gate.
- `usage-tab` the desktop Usage tab shows one card per account and pool, with the hosts that share it.

## How to get to it (user POV)

- Open Settings and pick `Usage`.
- Press `Ctrl+K` and run `Usage limits`.
- Send `/usage-limits` in a chat.
- An agent runs `~/.multibot/multibotd usage-limits --json` on its host.

## Driving it with multibotd

Preconditions:

- `~/.multibot/multibotd` is a release that has this feature. Older ones answer `get_usage_limits` with `bad_request`.
- A fresh `VERIFY_HOME` exists for the gate checks, so the live setting stays as it is.

- **Refused by default.** Run:

  ```sh
  HOME="$VERIFY_HOME" ~/.multibot/multibotd usage-limits --json; echo "exit $?"
  ```

  Expected: `Agent usage limits visibility is disabled in Multibot Settings.` on stderr and `exit 1`.

- **Allowed over the wire.** Run:

  ```sh
  printf '%s\n' '{"op":"set_agent_usage_limits_visible","enabled":true}' | HOME="$VERIFY_HOME" MULTIBOT_DISABLE_HUB=1 timeout 5 ~/.multibot/multibotd --stdio
  cat "$VERIFY_HOME/.multibot/usage-limits-config.json"
  HOME="$VERIFY_HOME" ~/.multibot/multibotd usage-limits; echo "exit $?"
  ```

  Expected: the file holds `{"allow_agents":true}` and the command ends with `exit 0`.

- **Real numbers.** Read the live accounts without changing the setting. Run:

  ```sh
  ~/.multibot/multibotd usage-limits --force
  agy usage
  ```

  Expected: the Antigravity rows match `agy usage`, and Codex shows `5-hour` and `Weekly`. Claude appears once a Multibot chat on this host has had a Claude reply. Neither the output nor `~/.multibot/usage-limits.json` holds an email address or a token.

- **Usage tab.** On `laptop1`, open Settings, then `Usage`. Expected: one card per account and pool. `Refresh` reads `Refreshing…` until every connected host has answered.

## Gotchas

- `agy usage` takes about seven seconds and is stopped after eight. Then the last numbers stay, with `Antigravity did not answer.`
- Results are cached for a minute. `Refresh` and `{"op":"get_usage_limits","refresh":true}` skip the cache; the command does not.
- A host with several Antigravity accounts cannot tell which one is active, so its rows are never merged with another host's.
- A window whose reset time has passed reads as 100% left until the provider reports again.
