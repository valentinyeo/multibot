# Multibot — Agent Instructions & Hard Invariants

## Product & User
- **Owner:** Valentin Yeo (product owner — short, plain English updates; bottom line up front; never ask him to merge, review code, or run manual QA unless hardware verification on his 2-GPU Windows laptop is needed).
- **Goal:** Lean, low-RAM, low-latency native Rust + **GPUI Kit** desktop workspace (`multibot.exe`) paired with a tiny compiled Linux VPS daemon (`multibotd`, ~3.5 MB RAM), replacing the legacy Zig/Python `multiprompt` app cleanly in parallel.

## Hard Invariants (NEVER Break)
1. **0% NVIDIA GPU by default on Windows:**
   - Patched DXGI adapter selector lives in `patches/gpui-pre-windows/src/directx_devices.rs` (wired via `[patch.crates-io]` in root `Cargo.toml`) and policy engine in `crates/multibot-gpu/`.
   - Uses `DXGI_GPU_PREFERENCE_MINIMUM_POWER`, explicitly skips NVIDIA (`VendorId == 0x10DE`), **never** falls back to NVIDIA (uses Windows WARP software rendering if iGPU fails), and exposes an in-app GPU picker + active-GPU status card.
   - Do **not** enable `gpui-fast` or drop the `patches/gpui-pre-windows` override.
2. **100% Parallel Coexistence with Legacy `multiprompt`:**
   - Never write to or modify `%APPDATA%\ZigShell`, legacy `valentinyeo/multiprompt`, or legacy VPS Python scripts.
   - Desktop stores data strictly under `%APPDATA%\Multibot` (`~/.config/multibot` on Linux). VPS daemon deploys strictly to `~/.multibot/multibotd`.
   - Importing SSH hosts/workspaces/favorites/keys (`IdentityFile`) from `%APPDATA%\ZigShell` is strictly **read-only**.
   - **Exception — Shared Account Sync Worker (`account.multiprompt.dev`):** `Multi Bot Desktop` **owns** the live Cloudflare Worker in `valentinyeo/multiprompt/service/` (deployed via `/home/valentin/projects/ceo/bin/deploy-account-service`). Whenever Desktop or Android adds a new `/v1/secrets/*` key or account sync route, update `service/worker.js` + `service/test/secrets.test.js` and deploy it live in the same wave.
3. **100% Keyboard Shortcuts Preserved:**
   - Single source of truth: `crates/multibot-keys/src/lib.rs` (wired in `crates/multibot-desktop/src/main.rs`; its unit tests assert the contract in GitHub CI). Never break existing chords (`Ctrl+K`, `Ctrl+Shift+K`, `Alt+I`, `Ctrl+Shift+I`, `Alt+1..9`, `Ctrl+1..9`, `Alt+C`, `Alt+Q`, `Alt+A`, `Alt+S`, `Alt+J/K`, `Alt+Left/Right`, `Ctrl+Shift+B`, `Ctrl+Shift+F`, `Ctrl+Shift+S`, `Ctrl+Shift+Space`, `Ctrl+,`, `Ctrl+N`, `Ctrl+T`, `Alt+T`, `Ctrl+Shift+N`, `Ctrl+Shift+W`, `F1`, `F2`, `Esc`).
   - Shortcut facts: `Ctrl+T / Alt+T = new chat`, `Ctrl+N = new OS window`, `Ctrl+Shift+N = new Room`, `Ctrl+W = close browser tab`, `Ctrl+Shift+W = dissolve session`. Always read `crates/multibot-keys/src/lib.rs` before advising Valentin on any shortcut.
4. **Low RAM, ~0% Idle CPU/GPU & Lean Footprint:**
   - Single Rust process managing multiple OS windows (`SharedAppStore` in `crates/multibot-desktop/src/state.rs`).
   - Keep `gpui-kit` on `default-features = false` (no unused `gpui-kit-assets`, `tree-sitter-*`, `syntect`, or JS shell unless explicitly needed).
   - Strictly demand-driven rendering — zero 60 FPS idle loops or silent-poll UI redraws.
   - Keep `multibotd` peak RSS `< 10 MB` on VPS.

## Visual Style
- Reduced, steady UX: never add new UI sections, buttons, pills, or banners without Valentin's explicit sign-off. Solve with existing tools (blue dots, sorting, existing controls) first; propose new UI elements before building them.
- **Muse / Grok Bot obsidian dark OLED theme** (`crates/multibot-desktop/src/theme.rs`):
  - `#0D0D0D` canvas, `#111111` sidebar, `#1A1A1A` cards/modals, `#2B2B2B` user bubbles, `#2A2A2A` hairlines.
  - Generous soft radii: **`18px`** chat bubbles & modals (`RADIUS_BUBBLE`, `RADIUS_MODAL`), **`12px`** sidebar/list rows (`RADIUS_ROW`), **full-pill** (`9999px`) floating header, composer bar, filter tabs, and shortcut chips (`RADIUS_CHIP`).
  - Prefer ready-made **`gpui-kit` / `gpui-component`** widgets over hand-drawn UI.
- **Alabaster Paper Day theme** (opt-in, `Ctrl+K → Theme: Day / Night / System`, saved as `theme` in settings): every color goes through a `theme.rs` token with a Night and a Day value. Night stays the default and byte-for-byte obsidian. Never hardcode an opaque `rgb(...)` in a view, and never add a theme toggle button to the chrome.

## Verification & Workflow
- **Verification:** `scripts/verify.sh` and `.github/workflows/ci.yml` are the only verification sources. Read them instead of restating them as prose; never add a parallel prose recipe.
- **Release notes:** GitHub CI generates release notes automatically from commit subjects (`feat(...)` / `fix(...)`). Parallel coding workers must NOT edit `CHANGELOG.md`; reserve updates for dedicated release/doc sweeps if desired. Keep release headings as `##` and each change as a single-line `-` bullet. The desktop embeds this file at compile time for its offline Changelog modal.
- **Hard Invariant #5 — Zero local builds or tests on this VPS (GitHub CI only):** Never run `cargo build`, `cargo test`, `cargo nextest`, `./scripts/verify.sh`, or `./e2e/run_e2e.sh` on this VPS. Keep commits small (one ticket per PR), push a feature branch, open a PR with auto-merge enabled, and let free GitHub-hosted CI build, run the full Linux + Windows test suites, and publish in ~5 minutes. If CI turns red, revert or fix forward immediately.
- **CI & Auto-Release (`.github/workflows/ci.yml`):** Every push to `main` builds Linux `multibotd` + Windows `multibot.exe` in parallel and publishes a GitHub Release (`v0.1.<run>`) with `multibot-windows-x64.zip`, `SHA256SUMS.txt`, and `update-manifest.json`. Running Windows apps auto-detect, prompt, verify SHA-256, swap, and relaunch cleanly.
- **Avoid heavy multi-round challenger loops** — iterate directly in small commits and let GitHub-hosted CI catch regressions.

## Rule Enforcement Table

| Rule | Enforced by |
|---|---|
| 0% NVIDIA GPU on Windows (no `gpui-fast`, keep `patches/gpui-pre-windows`) | `scripts/verify.sh` dependency-tree + symbol check in GitHub CI |
| Zero local builds or tests on this VPS (GitHub CI only) | `scripts/verify.sh` top-of-file CI-only gate (exits 1 unless `GITHUB_ACTIONS=true` or `CI=true`) |
| Single source of truth for agent rules | `scripts/verify.sh` checks the `CLAUDE.md -> AGENTS.md` symlink and rejects any revived `skills/verify-multibot` or `.claude/skills/verify-multibot` prose skill |
| Never commit `brief.txt`, `.audit/` planning files, or symlink `./target` | `.gitignore` + `scripts/verify.sh` hygiene checks |
| Theme tokens only, no hardcoded `rgb(0x...)` in views | `scripts/verify.sh` Check A |
| `gpui-kit` stays on `default-features = false` (no assets, no tree-sitter) | `scripts/verify.sh` Check B |
| `multibotd` stays lean (peak RSS < 10 MB, no HTTP/TLS/WebSocket/DB crates) | `scripts/verify.sh` Check C |
| `multibotd` owns auto-updating installed harness CLIs (`claude`, `agy`, `codex`, `pi`) every 6h across every connected host | `crates/multibotd/src/cli_versions.rs` unit tests in GitHub CI |
| Legacy `ZigShell` stays read-only (comment-only mentions ignored, allowlist enforced) | `scripts/verify.sh` Check D |
| Account secrets stay typed and deployed on `account.multiprompt.dev` before shipping clients | `AccountSecret` enum in `crates/multibot-core/src/account.rs` + `scripts/verify.sh` Check E + `multiprompt/service/test/secrets.test.js` |
| 100% keyboard shortcuts preserved | `crates/multibot-keys/src/lib.rs` unit tests in GitHub CI |
| Never misstate keyboard shortcuts (e.g. Ctrl+N is new window, Ctrl+T / Alt+T is new chat) | `scripts/check-shortcut-claims.py` Stop hook in `.claude/settings.json` + `scripts/verify.sh` `--self-test` (reads `crates/multibot-keys/src/lib.rs`) |
| Never edit `CHANGELOG.md` in feature workers | Auto-generated by `.github/workflows/ci.yml` from commit subjects |
| Parallel coexistence with legacy `multiprompt` | `crates/multibot-core` path isolation tests in GitHub CI |
| `.ship-lane: fast-pr`: every change lands through a PR with auto-merge (`gh pr merge --squash --auto`) once Linux + Windows CI pass | `.ship-lane` + GitHub branch protection on `main` |
| Zero Rust warnings: `cargo clippy --workspace --all-targets --no-deps -- -D warnings` (Linux) and the Windows Clippy steps fail the build | `scripts/verify.sh` + `.github/workflows/ci.yml` Clippy steps |
| CI never hides failures behind fail-fast: every run reports all failing tests at once | `--no-fail-fast` on `cargo nextest run` / `cargo test` in `scripts/verify.sh` and the Windows test step in `.github/workflows/ci.yml` |
| Start coding workers only through `scripts/launch-worker.sh` (checks `vps-state --can-launch worker`, refuses `main`, detaches `plan-pick --run` via `systemd-run --user --no-block` with `setsid` fallback only when unavailable, sends owner-chat wake-up pings via `env -u MULTIBOT_SESSION_ID` with `[WORKER ALERT — FAILED/NO PR]` + last 3 log lines when no PR was opened or updated) | `scripts/launch-worker.sh` guards |
