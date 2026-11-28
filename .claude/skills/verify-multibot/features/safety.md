# Crash capture, updates and GPU policy

Crash reports survive syncing, updates remain verifiable, and default Windows rendering never selects NVIDIA.

## Sub-features

- `crash-sync`: daemon acknowledges a report only after storing its JSON.
- `update-offer`: a ready update remains discoverable even with a hidden sidebar.
- `gpu-default`: local DXGI patch rejects NVIDIA and falls back to WARP.

## How to get to it (user POV)

- After a crash, restart the desktop so queued reports can sync to the daemon.
- Use the update card or Ctrl+K → Restart to update.
- Launch a fresh Windows profile without a GPU override; inspect GPU status.

## Driving it with daemon.py, nextest and Windows

Preconditions: parent skill Launch, release daemon, unique `PROOF_DIR`; matching Windows build for native checks.

- **Crash persistence:** run `timeout 90 .claude/skills/verify-multibot/scripts/daemon.py "$PROOF_DIR"`. Require `crash_recorded`, a matching stored JSON body, discovered fixture session and peak RSS below 10 MB. This proves transport/storage, not native crash capture.
- **Update safety:** run `timeout 900 cargo nextest run -p multibot-updater -p multibot-proto --test-threads 2`. Require checksum/swap/protocol tests pass; no real installed app is replaced.
- **Update entry:** run `timeout 900 cargo nextest run -p multibot-desktop --test-threads 2 -E 'test(wave1_updates_offers_install_even_with_hidden_sidebar_and_dismissed_card)'`. Require the install offer remains reachable.
- **GPU contract:** run `timeout 120 .claude/skills/verify-multibot/scripts/gpu.sh`, then `timeout 900 cargo nextest run -p multibot-gpu --test-threads 2`. Require patched Windows graph, no dGPU exports, NVIDIA rejection and software fallback.
- **Native GPU:** follow the parent skill's Windows lane; require WARP when forced, non-NVIDIA by default and 0% NVIDIA usage. Capture status and Task Manager.

## Gotchas

- Native crash capture and real auto-update/relaunch need Windows proof; protocol tests alone do not prove either.
- Only pair reports with symbols from the exact matching build; CI artifact retention is limited.
- `--smoke-test --gpu=warp` auto-exits after a rendered frame; require exit 0, no crash report and the non-NVIDIA software adapter report as in CI. It does not exercise normal persisted startup.
- Scratch HOME is deleted by Doctor, but `PROOF_DIR` is retained. Never delete real synced crashes.
