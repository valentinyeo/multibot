# Browser and terminal panes

Users browse, sign in to Google and open a shell without leaking hidden processes.

## Sub-features

- `browser-open`: show or hide the per-chat browser pane.
- `browser-google`: sign in using the profile's plain browser window.
- `terminal-open`: open a shell on demand, then close and release it.

## How to get to it (user POV)

- Alt+A toggles the browser; Alt+Q switches focus; Alt+W opens a URL in a new pane tab.
- Ctrl+K → Sign in to Google in this profile starts sign-in.
- Alt+C or Ctrl+K → Toggle Terminal opens/closes the terminal pane where supported.

## Driving it with nextest and Windows

Preconditions: parent skill environment; Windows native build for real browser/auth proof.
Use a disposable profile, not the owner's saved account.

- **Sign-in discovery:** run `timeout 900 cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(google_signin_is_discoverable_in_ctrl_k)'`. Require the palette entry; this does not authenticate.
- **Terminal:** run `timeout 900 cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(terminal_pane_stays_closed_and_spawns_no_process_until_alt_c) or test(alt_c_opens_terminal_pane_and_renders_output_in_obsidian_theme) or test(pressing_alt_c_again_closes_and_cleans_up_the_terminal_pane)'`. Require no initial child, output after opening, and child cleanup after close.
- **Native browser:** on Windows press Alt+A, enter an HTTPS URL and press Enter; require the requested page, then verify Alt+Q restores typing focus. Capture action and resulting pane.
- **Google:** invoke the palette sign-in entry, authenticate using authorized test credentials, close the plain browser, reopen the pane; require signed-in state. If credentials are unavailable, record a skip, never invent success.

## Gotchas

- Linux browser actions are not a substitute for Windows embedded-browser proof.
- Terminal headless tests inject a stub shell command at the existing process boundary.
- Sign-in is interactive and network-dependent. Never record passwords/tokens in evidence.
- Close only windows/processes started by this run.
