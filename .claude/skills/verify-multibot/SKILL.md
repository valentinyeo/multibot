---
name: verify-multibot
description: Verify Multibot through GitHub-hosted CI after pushing small commits. Never run local builds or tests on the VPS; use CI artifacts for crash and Windows GPU diagnosis.
---

# Verify Multibot

## VPS workflow — GitHub CI only

Never run local builds or tests on this VPS. This includes `cargo build`,
`cargo test`, `cargo nextest`, Rust compiler commands, `./scripts/verify.sh`,
`./e2e/run_e2e.sh`, and the verification helpers below. Never set `CI=true` or
`GITHUB_ACTIONS=true` locally to bypass the gate. Never add a self-hosted runner.

Keep commits small (one ticket per push), push straight to `origin/main`, and
watch GitHub-hosted CI for the exact pushed commit:

```bash
git push origin HEAD:main
gh run list --workflow ci.yml --commit "$(git rev-parse HEAD)" --limit 5
# Set RUN_ID to the matching run's numeric ID from the list.
gh run watch "$RUN_ID" --exit-status
gh run view "$RUN_ID" --json headSha,status,conclusion,jobs
gh release list --limit 5
```

Require matching `headSha` and green Linux, Windows and packaging jobs. If CI
turns red, fix forward or revert immediately; never rerun the suite on this VPS.
A release list alone does not prove this commit passed.

## GitHub-hosted CI recipes — never on this VPS

All build, test, E2E and helper commands below are for GitHub-hosted runners only,
from the repo root. Windows interaction recipes require an isolated Windows
machine. Desktop is native GPUI Kit; Linux headless tests are not proof of Windows
rendering, browser embedding, Google authentication or physical GPU usage.
Use the compiled daemon, never a Python replacement for it.

### Launch (GitHub-hosted runner only)

```bash
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2
export NEXTEST_TEST_THREADS=2
export PROOF_DIR="$(mktemp -d /tmp/multibot-proof.XXXXXX)"
set -o pipefail
timeout 900 cargo build --release -p multibotd 2>&1 | tee "$PROOF_DIR/build.log"
```

CI runner prerequisites: stable Rust, cargo-nextest, Python 3, Linux GPUI development
libraries (the exact apt packages are in `.github/workflows/ci.yml`), and tmux for E2E.
Do not install or invoke these tools for local verification on this VPS.

The daemon is usable when `hello` returns `hello_ack`, then discovery responds.
The helper below launches `target/release/multibotd --stdio` itself (honors
`CARGO_TARGET_DIR`), seeds one transcript under a disposable HOME, and tears down.
No account credentials or existing desktop/daemon instance are needed.

## Doctor

```bash
"${CARGO_TARGET_DIR:-target}/release/multibotd" --version
timeout 90 .claude/skills/verify-multibot/scripts/daemon.py "$PROOF_DIR"
```

Require exit 0. Doctor checks version, the running PID and binary hash, protocol
version 1, ping nonce, normal session-list shape, archived fixture discovery,
crash-file persistence and `/proc` peak RSS strictly below 10,000,000 bytes.
Run it first when the daemon looks wrong; do not drive a user's running instance.

**Protocol correction:** this repo uses newline-delimited tagged JSON, not JSON-RPC
2.0. `ListSessions` is `{"op":"list_sessions","limit":50}`. Crash submission is
`ReportCrash` / `{"op":"report_crash","report_id":"…","payload_json":"…"}`,
not `SubmitCrashReport`. Replies are `hello_ack`, `sessions`, `crash_recorded`.
Default discovery is live-only; `include_archived:true` makes the seeded transcript
visible without spawning a paid agent or touching legacy data.

## Drive

### Hard Invariant #1

```bash
timeout 120 .claude/skills/verify-multibot/scripts/gpu.sh 2>&1 | tee "$PROOF_DIR/gpu.log"
```

Checks the **Windows** cargo dependency graph for local
`patches/gpui-pre-windows`, rejects `gpui-fast`, and rejects
`NvOptimusEnablement` / `AmdPowerXpress` anywhere in `crates/` or `patches/`.
The workspace GPU tests prove NVIDIA exclusion and WARP fallback logic; only a
Windows run can prove actual selected adapter and 0% NVIDIA usage.

### What changed → Exact fast targeted proof → Full CI gate

Commands below assume the Launch environment; prefix tests with `timeout 900`.
Use `--test-threads 2` even when other nextest thread settings exist.

| What changed | Exact fast targeted proof | Full CI gate |
| --- | --- | --- |
| Protocol, pure core, keys, GPU, updater | `cargo nextest run -p multibot-proto -p multibot-core -p multibot-keys -p multibot-gpu -p multibot-updater --test-threads 2` | Full gate below |
| Desktop state, widgets, chat or focus | `cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(daily_driver_)'` plus affected Feature Map tests | Full gate + Windows for native changes |
| Daemon/discovery/crash storage | `cargo nextest run -p multibotd --test-threads 2` then release build + Doctor | Full gate + E2E |
| Windows dependencies/GPU | `.claude/skills/verify-multibot/scripts/gpu.sh` and `cargo nextest run -p multibot-gpu --test-threads 2` | Full gate + Windows smoke |
| Browser/Google sign-in/native terminal | Feature Map tests below | Full gate + Windows interaction proof |
| Verification docs/helpers | GPU helper + release build + Doctor + one targeted nextest | Full gate |

Full gate (same workspace unit + headless GPUI Kit journeys as CI, then
release daemon, version and stdio handshake):

```bash
timeout 900 ./scripts/verify.sh 2>&1 | tee "$PROOF_DIR/full.log"
```

`verify.sh` prefers nextest, passes `RUST_TEST_THREADS` unless
`NEXTEST_TEST_THREADS` is set, and falls back to `cargo test` if nextest is absent.
Install nextest before claiming nextest coverage. Explicit workspace gate plus
optional doctests (currently no runnable workspace doctests; nextest omits them):

```bash
timeout 900 cargo nextest run --workspace --test-threads 2
timeout 900 cargo test --workspace --doc
```

### Opaque-box E2E

```bash
# Build first: the runner otherwise may fall back to a stale release binary.
timeout 900 cargo build --release -p multibotd
export E2E_MULTIBOTD_BIN="$(realpath "${CARGO_TARGET_DIR:-target}/release/multibotd")"
timeout 900 ./e2e/run_e2e.sh --tier all --no-build --json-report "$PROOF_DIR/e2e.json"
```

`--tier` is required; a bare `./e2e/run_e2e.sh` exits 2. For a focused run,
replace `all` with `1`, `2`, `3` or `4`, and optionally add `--filter` with a
regex matching test ID/title/area/feature. `--list` only lists, never proves.
Some E2E cases inspect source contracts; do not call those live UI proof.
At MBRU-152 validation the all-tier run exceeded 900s; tier-1 baseline failed
T1-DMN-02 and T1-INV-03/04/05/06 on unchanged code. Preserve the JSON report,
report failures honestly, and diagnose them rather than weakening assertions.

### Windows release and symbols (Windows/CI lane only)

Use a CI run for the **exact tested commit**, not simply the newest successful run.
Set `RUN_ID` to its numeric ID after listing. Never claim Windows proof on Linux.

```bash
gh run list --workflow ci.yml --commit "$(git rev-parse HEAD)" --limit 5
gh run view "$RUN_ID" --json headSha,status,conclusion,jobs
gh run download "$RUN_ID" -n multibot-windows-exe -D "$PROOF_DIR/windows"
gh run download "$RUN_ID" -n multibot-windows-pdb -D "$PROOF_DIR/symbols"
test -s "$PROOF_DIR/windows/multibot.exe"
test -s "$PROOF_DIR/symbols/multibot.pdb"
```

Require matching headSha and green Linux, Windows and packaging jobs. EXE retention
is 1 day; PDB retention is 14 days. Missing/expired symbols are a reported gap,
not permission to pair a crash with a different build's PDB. Download to a new
proof directory for each run. Inspect synced crash reports read-only:

```bash
if test -d "$HOME/.multibot/crashes"; then
  find "$HOME/.multibot/crashes" -maxdepth 1 -type f -name '*.json' -print
else
  echo 'No synced crash directory on this host'
fi
```

Read the matching JSON locally; retain its version/build identity with the exact
CI run and matching PDB for symbolization. Do not upload report contents or secrets.

On Windows, in the downloaded EXE directory, use the same isolated smoke recipe
as CI. Smoke uses default in-memory settings, skips persisted workspace/connection
and update startup, renders a frame and quits after 500ms. It is not an auth,
interaction or real-update test. Keep this scratch directory as evidence:

```powershell
$ErrorActionPreference = 'Stop'
$env:MULTIBOT_DATA_DIR = Join-Path $env:TEMP ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $env:MULTIBOT_DATA_DIR | Out-Null
$p = Start-Process .\multibot.exe -ArgumentList '--smoke-test','--gpu=warp' -PassThru
if (-not $p.WaitForExit(15000)) { $p.Kill(); $p.WaitForExit(); throw 'Smoke timeout' }
if ($p.ExitCode -ne 0) { throw "Smoke exit $($p.ExitCode)" }
$report = @(Get-Content (Join-Path $env:MULTIBOT_DATA_DIR 'last-gpu.txt'))
if (@($report | Where-Object { $_ -eq "MODE`tsoftware_only" }).Count -ne 1) { throw 'Wrong GPU mode' }
$active = @($report | Where-Object { $_.StartsWith("ACTIVE`t") })
if ($active.Count -ne 1) { throw 'Missing active adapter' }
$f = $active[0] -split "`t"
if ($f.Count -ne 7 -or [Convert]::ToUInt32($f[2],16) -eq 0x10DE -or $f[5] -ne '1') { throw 'Not non-NVIDIA WARP' }
if (@(Get-ChildItem (Join-Path $env:MULTIBOT_DATA_DIR 'crashes') -Filter *.json -Recurse -ErrorAction SilentlyContinue).Count) { throw 'Smoke crash report' }
$report
```

For real user journeys, launch **without** `--smoke-test` in a disposable
Windows user/profile. Repeat without a GPU override in that fresh profile:
require non-NVIDIA adapter (or WARP), and 0% NVIDIA in Task Manager. A saved
explicit GPU override is not evidence of the default. Capture window/GPU status
and Task Manager. Never overwrite the owner's profile or credentials.

## Feature Map

For table selectors run this exact recipe, substituting the expression in `-E`:

```bash
timeout 900 cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(google_signin_is_discoverable_in_ctrl_k)'
```

Require a nonzero number of matching tests; no-tests is not a pass.
[Feature recipes](features/README.md) document entry points and observable states.

| User journey | Exact nextest expression / command | Observable proof / boundary |
| --- | --- | --- |
| Chat & Inline Quoting | `test(message_navigation_scroll_menu_copy_reply_quote_and_focus) or test(highlighted_quotes_use_shortcut_and_pill_and_send_in_commentary_order)` | Navigate, quote selection, send; correct message and focus |
| Sidebar & Workspaces | `test(workspace_header_palette_filters_all_favorites_and_named_workspace)` | Palette switches to requested workspace/filter |
| Inbox & Lifecycle | `test(lifecycle_done_hibernate_modes_peek_reply_and_timer)` | Done/hibernate/peek/reply transitions and timer wake |
| Browser Pane & Google Sign-in | `test(google_signin_is_discoverable_in_ctrl_k) or test(daily_driver_browser_shortcuts_are_forwarded_without_changing_terminal_keys)` | Palette/shortcut contracts only; Windows: Alt+A, navigate, Ctrl+K → Sign in to Google in this profile, complete sign-in and reopen pane; capture signed-in state, never credentials |
| Built-in Terminal | `test(terminal_pane_stays_closed_and_spawns_no_process_until_alt_c) or test(alt_c_opens_terminal_pane_and_renders_output_in_obsidian_theme) or test(pressing_alt_c_again_closes_and_cleans_up_the_terminal_pane)` | Closed owns no child; Alt+C opens/output; close cleans up; headless terminal uses a stub command |
| Crash Capture & Auto-Update | Doctor; `cargo nextest run -p multibot-updater -p multibot-proto --test-threads 2`; desktop `test(wave1_updates_offers_install_even_with_hidden_sidebar_and_dismissed_card)` | Crash JSON persisted and acknowledged; update offer/hash/swap contracts; actual native crash/relaunch requires Windows |
| Keyboard Shortcuts | `cargo nextest run -p multibot-keys --test-threads 2`; desktop `test(wave1_settings_console_tabs_hosts_and_canonical_shortcuts)` | Canonical `docs/keyboard-shortcuts.md` chords and settings journey |
| GPU Policy | GPU helper; `cargo nextest run -p multibot-gpu --test-threads 2` | Patched graph, NVIDIA rejection, WARP fallback; default hardware use still needs Windows |

## Evidence

Keep command, exit code, commit SHA, transcript and side effects under `PROOF_DIR`.
Doctor records the exact binary SHA, requests/replies, stored crash JSON, stderr
and `/proc` RSS. Its evidence survives scratch HOME cleanup. Log build/test output
with `tee` and `pipefail`; UI evidence includes action **and** resulting state.
Exercise real user paths, not internal setters; mocks only at existing external
boundaries. Headless GPUI tests are bounded regression proof, not native screenshots.
Report skipped/unavailable Windows or CI steps explicitly; never infer a pass.

## Cleanup

Doctor closes stdin, requires clean exit, terminates/kills only its own PID on
failure, and removes its temporary HOME (including fixture/crash files and sockets).
It never touches `%APPDATA%/ZigShell`, legacy repositories or live agents.
Do not remove `PROOF_DIR`; confirm `daemon.jsonl`, `crash.json` and
`daemon-status.txt` still exist after teardown. Close only your Windows smoke
instance. Never kill by process name. Keep future recipes current with
`/maintain-verification-skill`.

## Helpers

Executable `scripts/gpu.sh` is the read-only Windows graph/export check;
`scripts/daemon.py "$PROOF_DIR"` drives the actual compiled Linux daemon in isolation.
Both invocations appear above; neither substitutes mocks for the daemon.
