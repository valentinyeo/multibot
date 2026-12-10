# Desktop Computer View

Computer View is the right-hand pane beside the chat that shows the active host's real desktop. Opening it on a configured host forwards the host's own noVNC server to a private loopback port and loads it scaled to the pane, so the user sees the machine they are working on without typing an address, and closing the pane leaves no forward and no browser process behind.

## Sub-features

- `computer-open` opens the pane on the active host's desktop through a fresh SSH forward.
- `computer-scaled` loads `vnc.html?autoconnect=1&resize=scale`, so the remote screen fills the pane at any size.
- `computer-close` tears the pane down: no `ssh` forward, no `msedgewebview2.exe`, no native child window.
- `computer-manual-url` connects to a typed address instead, replacing the forward.
- `computer-reload` retries the forward when the last attempt failed.
- `computer-gpu` keeps the desktop's rendering off the NVIDIA adapter.
- `computer-resize` drags the divider between chat and the pane to widen or narrow it, double-clicks the divider to reset the width, and remembers the width across restarts.

## How to get to it (user POV)

- `Ctrl+K` then `Toggle Computer View`, from the chat surface.
- The chat `...` menu row `Toggle Computer View`.
- `Alt+A` docks the shared browser pane; Computer View is the desktop pane entry point beside it.
- Closing with the pane's X button, or `Esc` while the URL field has focus.

## Driving it with lh

Preconditions:

- On the VPS: `x11vnc` listens on `127.0.0.1:5900` and `websockify` on `127.0.0.1:6080`.
- `~/.local/bin/lh status` reports the `laptop1` agent connected.
- The installed desktop app on `laptop1` has at least one SSH host configured, and that host is the active one.

- **The remote desktop stack is up.** Run on the VPS:

  ```sh
  ss -ltnp | grep -E '127.0.0.1:(5900|6080)'
  curl -fsSI http://127.0.0.1:6080/vnc.html | head -n 1
  ```

  Expected: one listener line for `5900` and one for `6080`, and `HTTP/1.1 200 OK`.

- **Opening the pane starts a forward.** On `laptop1`, open `Ctrl+K` → `Toggle Computer View`, then run:

  ```sh
  ~/.local/bin/lh shell 'Get-Process ssh -ErrorAction SilentlyContinue | Select-Object Id,ProcessName'
  ```

  Expected: one `ssh` process whose command line carries `-N` and `-L 127.0.0.1:<port>:127.0.0.1:6080`. Read the command line with:

  ```sh
  ~/.local/bin/lh shell 'Get-CimInstance Win32_Process -Filter "Name=''ssh.exe''" | Select-Object ProcessId,CommandLine'
  ```

- **The pane really shows the desktop.** The status line reads `Connected`, the URL field shows `http://127.0.0.1:<port>/vnc.html?autoconnect=1&resize=scale`, the remote screen paints inside the pane, and no password appears in the URL field, the status line, or the remembered address.

- **The forward is a browser, not a GPU load.** Run:

  ```sh
  ~/.local/bin/lh shell 'Get-Process msedgewebview2 -ErrorAction SilentlyContinue | Select-Object Id,ProcessName'
  ~/.local/bin/lh shell 'Get-Content "$env:APPDATA\Multibot\last-gpu.txt"'
  ```

  Expected: at least one `msedgewebview2` process, and `last-gpu.txt` names a non-NVIDIA adapter (or Windows WARP). NVIDIA never appears.

- **Closing takes everything down.** Close the pane with its X button, then repeat both process reads.

  Expected: zero `ssh.exe` forwarding `6080` and zero `msedgewebview2.exe` belonging to the app. A second `Alt+F4`-free run of the same reads should show the same empty result, which proves nothing respawned.

- **A typed address replaces the forward.** Open the pane, type `http://127.0.0.1:6080` or another address, press `Enter`, then read the processes again.

  Expected: the auto-opened `ssh.exe` is gone unless the typed address is the forward's own port, and the pane loads the typed address.

## Gotchas

- The forward uses a random local port picked at open time. Copying the port from a previous run fails, because that port stops forwarding when the pane closes.
- `Get-Process ssh` also matches the daemon's own SSH connection to the host. Identify the forward by its command line: only the pane's forward carries `-N` together with `-L 127.0.0.1:<port>:127.0.0.1:6080`.
- The VNC password is read from `x11vnc -showrfbauth` and handed to the webview in the URL fragment only. If no password is available the desktop still loads and noVNC asks for it.
- A failed first attempt shows the failure text in the status line and leaves the connect prompt visible. `Reload` retries the forward; typing an address switches to that address instead.
- `msedgewebview2.exe` is shared by any WebView2 host on the machine. Compare the process list before and after the close, never a single snapshot.
- Never restart the shared browser unit or kill Valentin's session to prove this feature. Drive only the desktop app on `laptop1`.
