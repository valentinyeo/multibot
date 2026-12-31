# Desktop updates and workspaces

Multibot Desktop updates itself from the published GitHub Release and keeps its state in a profile folder under `%APPDATA%\Multibot`, next to the legacy `%APPDATA%\ZigShell` profile that belongs to the old `multiprompt` app. A user sees this as "the app updated to the new version and my workspaces are still there", so an update change is only proven when the published assets verify, the profile survives a restart, and the legacy folder is untouched.

## Sub-features

- `release-assets` the release carries `multibot-windows-x64.zip`, `Multibot-Setup-x64.exe`, `SHA256SUMS.txt`, and `update-manifest.json`.
- `release-checksum` the zip hash in `SHA256SUMS.txt` and in `update-manifest.json` both match the downloaded file.
- `release-manifest` the manifest names the version, tag, asset name, size, and all three hashes.
- `workspace-persist` `%APPDATA%\Multibot\workspaces.json` survives closing and reopening the app.
- `profile-isolation` `%APPDATA%\ZigShell` is unchanged after an update and after a restart.
- `settings-persist` the theme and other saved settings live in `%APPDATA%\Multibot\settings.json`, not in the legacy folder.
- `sidebar-groups` with `show_sidebar_groups` off, every workspace shows one flat list, `workspaces.json` keeps its groups, and turning it back on restores the group headers.
- `smart-sections` with `all_sidebar_smart_sections` on, the All sidebar splits into Unread, Active, Proactive and Idle, each chat sits in one of them, Idle starts collapsed, and every other workspace and view looks the same. Read chats untouched for 24 hours fade whether this is on or off.
- `keep-in-tray` with `keep_running_in_tray` on, closing the last window hides it to the Windows tray and `multibot.exe` stays running; tray Quit, `Ctrl+K` Quit Multibot, and an update restart end the process and remove the icon.
- `single-instance` launching `multibot.exe` again exits with code 0 and brings the open window to the front, whether it was behind other apps, minimized or in the tray; an update and a Settings restart still hand over to the new process. The `second-launch` step in `scripts/verify-windows-ui.ps1` drives it.

## How to get to it (user POV)

- Launch Multibot Desktop on `laptop1`; a newer release prompts, verifies the hash, swaps the binary, and relaunches.
- Add a workspace with `Ctrl+N`, close the app, reopen it, and the workspace is still listed.
- Turn on Keep running in tray in Settings, General, or from `Ctrl+K`. Close the window, then click the tray icon to bring it back, or right-click it to quit.
- Turn off Show sidebar groups in Settings, General, or from `Ctrl+K`. `Ctrl+K` Switch to All workspace opens the list of every session.
- Turn on Smart sections in All in Settings, General, or from `Ctrl+K`, then press `Alt+1`. Click a section header to collapse or expand it. With it off, turning on one section (Unread, Proactive or Idle) shows only that one plus Active, and turning off the last one returns the flat list. Right-click a chat there and choose Pin / unpin session to top: it moves to Pinned above every section and stays there whatever its state.
- Open the changelog from the app menu to read the notes embedded at build time.
- The legacy `multiprompt` app keeps its own `%APPDATA%\ZigShell` profile and must look exactly as it did before.

## Driving it with multibotd and lh

Preconditions:

- `~/.local/bin/lh status` reports the Windows agent connected.
- The release tag under test is published on GitHub with all four assets.
- Valentin's real `%APPDATA%\Multibot` profile is copied aside before any upgrade attempt, so a failure restores in one step.
- Nothing in this recipe writes to `%APPDATA%\ZigShell`.

- **List the release assets.** Run:

  ```sh
  gh api repos/valentinyeo/multibot/releases/latest \
    --jq '.tag_name, (.assets[].name)'
  ```

  Expected: the tag first, then `multibot-windows-x64.zip`, `Multibot-Setup-x64.exe`, `SHA256SUMS.txt`, `update-manifest.json`.

- **Download and verify the hash.** Run:

  ```sh
  RUN_ID=$(date +%Y%m%d-%H%M%S)
  mkdir -p "/tmp/multibot-proof-$RUN_ID"
  gh release download "$(gh api repos/valentinyeo/multibot/releases/latest --jq .tag_name)" \
    --repo valentinyeo/multibot --pattern 'multibot-windows-x64.zip' \
    --pattern 'SHA256SUMS.txt' --pattern 'update-manifest.json' \
    --dir "/tmp/multibot-proof-$RUN_ID"
  (cd "/tmp/multibot-proof-$RUN_ID" && sha256sum -c <(grep multibot-windows-x64.zip SHA256SUMS.txt))
  ```

  Expected: `multibot-windows-x64.zip: OK` and exit code `0`.

- **Cross-check the manifest.** Run:

  ```sh
  jq '{schema_version, version, tag, asset: .windows_x64.asset_name,
       size: .windows_x64.size_bytes, sha256: .windows_x64.sha256}' \
    "/tmp/multibot-proof-$RUN_ID/update-manifest.json"
  sha256sum "/tmp/multibot-proof-$RUN_ID/multibot-windows-x64.zip"
  ```

  Expected: `sha256` equals the `sha256sum` output, `tag` equals the release tag, and `size` equals the file size in bytes.

- **Read the profile on Windows.** Run:

  ```sh
  ~/.local/bin/lh read '%APPDATA%\Multibot\workspaces.json' --tail 20
  ```

  Expected: JSON with at least one workspace entry. Record the entry count.

- **Add a workspace and restart.** Add a workspace with `Ctrl+N` in the app, close the app, reopen it, then read the file again:

  ```sh
  ~/.local/bin/lh shell 'Get-Process multibot -ErrorAction SilentlyContinue | Select-Object Id,ProcessName'
  ~/.local/bin/lh read '%APPDATA%\Multibot\workspaces.json' --tail 20
  ```

  Expected: the new entry is present after the restart and the earlier entries are unchanged.

- **Confirm the legacy profile is untouched.** Capture the legacy tree before and after the run:

  ```sh
  ~/.local/bin/lh find '%APPDATA%\ZigShell' '*' > "/tmp/multibot-proof-$RUN_ID/zishell-before.txt"
  ~/.local/bin/lh find '%APPDATA%\ZigShell' '*' > "/tmp/multibot-proof-$RUN_ID/zishell-after.txt"
  diff "/tmp/multibot-proof-$RUN_ID/zishell-before.txt" "/tmp/multibot-proof-$RUN_ID/zishell-after.txt"
  ```

  Expected: `diff` prints nothing and exits `0`.

- **Confirm the desktop still runs the new build.** Run:

  ```sh
  ~/.local/bin/lh shell '(Get-Item "$env:LOCALAPPDATA\Multibot\multibot.exe").VersionInfo.FileVersion'
  ```

  Expected: the file version matches the release tag under test.

- **UI proof.** Run the desktop harness and keep the screenshots:

  ```sh
  ~/.local/bin/lh shell 'pwsh -NoProfile -File scripts/verify-windows-ui.ps1 -Exe "$env:LOCALAPPDATA\Multibot\multibot.exe" -EvidenceDir "$env:TEMP\multibot-ui"'
  ```

  Expected: `result.json` reports `"pass": true` with a screenshot per step, and `doctor.json` records the process id, window handle, working set, and active GPU.

## Gotchas

- `%APPDATA%` expands inside a Windows PowerShell command, not in the VPS shell. Quote it so `lh` passes the literal path through.
- The updater verifies the hash before swapping. A zip that fails `sha256sum -c` must stop the run, never be installed to see what happens.
- Never delete or rewrite `%APPDATA%\ZigShell`. Legacy `multiprompt` reads it live, and a change there breaks a running product.
- `workspaces.json` is written by the desktop app, so a stale copy from a backup will look like a successful add if you restore it mid-run. Copy the real profile aside, do not restore it while proving a new entry.
- `multibot.exe` launched from a headless service session has no interactive desktop and the harness fails with `This check requires an interactive Windows desktop`.
- The ARM64 workflow publishes `SHA256SUMS-arm64.txt`, a different file. Do not verify the x64 zip against it.
- Release notes are generated from commit subjects, so the changelog in the app matches the tag only after the release job finished. Check the release, not a local changelog edit.
