# Multibot

Native Rust + GPUI Kit workspace for running multiple AI agents on local and remote VPS hosts, plus a tiny Linux daemon (`multibotd`).

## Pillars
- **0% NVIDIA GPU:** patched `gpui-pre-windows` DXGI selection picks the iGPU, skips NVIDIA, falls back to Windows WARP. Never enable `gpui-fast`.
- **Lean:** one Rust process for all windows, `gpui-kit` with `default-features = false`, demand-driven rendering, `multibotd` under 10 MB RSS.
- **Coexists with legacy Multiprompt:** data lives in `%APPDATA%\Multibot` and `~/.multibot/multibotd`; `%APPDATA%\ZigShell` stays read-only.

## Crates
`multibot-proto` protocol, `multibot-gpu` GPU policy, `multibot-core` settings and legacy import, `multibotd` daemon, `multibot-desktop` GPUI app.

## Builds, tests, releases
GitHub Actions runs every build, test, and release (`.github/workflows/ci.yml`). Never build or test locally on a VPS.
