#!/usr/bin/env bash
set -euo pipefail

if [[ "${GITHUB_ACTIONS:-}" != "true" && "${CI:-}" != "true" ]]; then
    echo "ERROR: Local builds and tests on this VPS are forbidden." >&2
    echo "Fix: Commit small changes, push to GitHub (git push origin HEAD:main), and watch GitHub Actions (gh run watch)." >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

echo "==> Checking repository hygiene and single-source agent rules..."
if git ls-files --error-unmatch brief.txt >/dev/null 2>&1; then
    echo "FAIL: brief.txt must not be tracked. Add brief.txt to .gitignore, run git rm --cached brief.txt, and rm -f brief.txt." >&2
    exit 1
fi
if git ls-files --error-unmatch target >/dev/null 2>&1 || [[ -L target ]]; then
    echo "FAIL: target must be untracked and not a symlink. Remove it from the index with git rm -r --cached target; remove any symlink and use a real ./target directory. Symlinking target breaks current_exe == CARGO_BIN_EXE_multibotd." >&2
    exit 1
fi
if [[ ! -L CLAUDE.md || "$(readlink CLAUDE.md)" != "AGENTS.md" ]]; then
    echo "FAIL: CLAUDE.md must be a relative symlink to AGENTS.md. Run rm -f CLAUDE.md && ln -s AGENTS.md CLAUDE.md." >&2
    exit 1
fi
if [[ -e skills/verify-multibot || -L skills/verify-multibot ]]; then
    echo "FAIL: Remove duplicate skills/verify-multibot; use .claude/skills/verify-multibot/SKILL.md as the single source of truth." >&2
    exit 1
fi

echo "==> Checking Hard Invariant #1 (Windows DXGI patch graph, no gpui-fast, no dGPU exports)..."
win_tree="$(cargo tree -p multibot-desktop --target x86_64-pc-windows-msvc -f "{p}")"
if grep -qi 'gpui-fast' <<< "${win_tree}"; then
    echo "FAIL: Forbidden 'gpui-fast' detected in multibot-desktop Windows dependency tree!" >&2
    exit 1
fi
if ! grep -q 'gpui-pre-windows.*patches/gpui-pre-windows' <<< "${win_tree}"; then
    echo "FAIL: Expected local patches/gpui-pre-windows in multibot-desktop Windows dependency tree!" >&2
    exit 1
fi
if grep -rnE 'NvOptimusEnablement|AmdPowerXpress' crates/ patches/; then
    echo "FAIL: Forbidden dGPU export symbol (NvOptimusEnablement/AmdPowerXpress) detected!" >&2
    exit 1
fi

echo "==> Running full workspace tests (unit + headless GPUI Kit UI journeys)..."
if command -v cargo-nextest >/dev/null 2>&1; then
    nextest_args=()
    if [[ -z "${NEXTEST_TEST_THREADS:-}" && -n "${RUST_TEST_THREADS:-}" ]]; then
        nextest_args+=(--test-threads "${RUST_TEST_THREADS}")
    fi
    cargo nextest run --workspace --no-fail-fast --status-level fail --final-status-level slow "${nextest_args[@]}"
    # Workspace crates have no runnable doctests; skip the separate doctest pass.
else
    cargo test --workspace --no-fail-fast
fi

echo "==> Checking harness parity probe isolation and negative controls (hermetic)..."
python3 scripts/harness-parity-probe.py --self-test

echo "==> Building release multibotd & verifying --version and --stdio protocol..."
cargo build --release -p multibotd

ver_out="$(./target/release/multibotd --version)"
if ! grep -Eq '^multibotd [0-9]+\.[0-9]+\.[0-9]+' <<< "${ver_out}"; then
    echo "FAIL: Unexpected multibotd --version output: '${ver_out}'" >&2
    exit 1
fi

out="$(printf '{"op":"hello","client_version":"0.1.0"}\n{"op":"ping","nonce":1}\n' | ./target/release/multibotd --stdio)"
grep -q '"hello_ack"' <<< "${out}"
grep -Eq '"binary_hash":"[0-9a-f]{12}"' <<< "${out}"
grep -q '"pong"' <<< "${out}"

echo "==> PASS: all Multibot verification journeys succeeded."
