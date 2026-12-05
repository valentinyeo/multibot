#!/usr/bin/env bash
set -euo pipefail

if [[ "${GITHUB_ACTIONS:-}" != "true" && "${CI:-}" != "true" ]]; then
    echo "ERROR: Local builds and tests on this VPS are forbidden." >&2
    echo "Fix: Commit small changes on a feature branch, open a PR with auto-merge (gh pr merge --squash --auto), and watch GitHub Actions via cached REST API." >&2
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
if git ls-files .audit | grep -q .; then
    echo "FAIL: .audit/ planning files must not be tracked. Move scratch notes out of the repo and run git rm -r --cached .audit." >&2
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
for dead_skill in skills/verify-multibot .claude/skills/verify-multibot; do
    if [[ -e "${dead_skill}" || -L "${dead_skill}" ]]; then
        echo "FAIL: ${dead_skill} is dead prose. scripts/verify.sh and .github/workflows/ci.yml are the only verification sources; delete that directory." >&2
        exit 1
    fi
done

echo "==> Checking mechanical repo invariants (theme tokens, dependency floors, legacy isolation)..."
static_fail=0

# Check A: desktop views must take colors from theme.rs, never hardcode an opaque hex.
rgb_hits="$(grep -rnE --exclude='theme.rs' --exclude='*_tests.rs' --exclude='tests.rs' --exclude-dir='*_tests' --exclude-dir='tests' 'rgb\(0x[0-9a-fA-F]+\)' crates/multibot-desktop/src/ || true)"
if [[ -n "${rgb_hits}" ]]; then
    echo "${rgb_hits}" >&2
    echo "FAIL: Hardcoded rgb(0x...) literal found in desktop view. Move the color into crates/multibot-desktop/src/theme.rs with both Night and Day values." >&2
    static_fail=1
fi

# Check B: gpui-kit stays lean (no default features, no assets or tree-sitter).
gpui_kit_lines="$(grep -nE '^[[:space:]]*gpui-kit[[:space:]]*[.=]' crates/multibot-desktop/Cargo.toml || true)"
if [[ -z "${gpui_kit_lines}" ]]; then
    echo "FAIL: crates/multibot-desktop/Cargo.toml lost its gpui-kit dependency. Restore gpui-kit = { version = \"0.11.0\", default-features = false, features = [\"component\", \"syntect\"] }." >&2
    static_fail=1
else
    while IFS= read -r line; do
        if [[ "${line}" != *"default-features = false"* ]]; then
            echo "${line}" >&2
            echo "FAIL: gpui-kit must keep default-features = false in crates/multibot-desktop/Cargo.toml. Add default-features = false to that dependency line." >&2
            static_fail=1
        fi
    done <<< "${gpui_kit_lines}"
fi
gpui_kit_heavy="$(grep -nE 'gpui-kit-assets|tree-sitter' crates/multibot-desktop/Cargo.toml || true)"
if [[ -n "${gpui_kit_heavy}" ]]; then
    echo "${gpui_kit_heavy}" >&2
    echo "FAIL: gpui-kit must not enable gpui-kit-assets or tree-sitter. Remove those features and keep gpui-kit = { version = \"0.11.0\", default-features = false, features = [\"component\", \"syntect\"] }." >&2
    static_fail=1
fi

# Check C: multibotd stays under 10 MB RSS, so no heavy HTTP/TLS/WebSocket/DB crates.
heavy_hits="$(grep -nE '^[[:space:]]*(reqwest|rustls|tokio-tungstenite|hyper|sqlx)[[:space:]]*[.=]' crates/multibotd/Cargo.toml || true)"
if [[ -n "${heavy_hits}" ]]; then
    echo "${heavy_hits}" >&2
    echo "FAIL: multibotd must stay lean (peak RSS < 10 MB). Remove the heavy HTTP/TLS/WebSocket/DB dependency from crates/multibotd/Cargo.toml and use the plain tokio transport multibot-proto already provides." >&2
    static_fail=1
fi

# Check D: legacy ZigShell data is read-only, so only these files may mention it.
zigshel_allowlist="crates/multibot-core/src/zigshel_import.rs
crates/multibot-core/src/browser_pane.rs
crates/multibot-core/src/settings.rs
crates/multibot-core/src/voice.rs
crates/multibot-core/src/workspaces.rs
crates/multibot-desktop/src/browser_pane_windows.rs
crates/multibot-desktop/src/computer_view.rs
crates/multibot-desktop/src/palette_catalog.rs
crates/multibot-desktop/src/settings.rs
crates/multibotd/src/providers/activity.rs"
zigshel_files="$(grep -rlF --exclude='*_tests.rs' --exclude='tests.rs' --exclude-dir='*_tests' --exclude-dir='tests' 'ZigShell' crates/ || true)"
while IFS= read -r file; do
    if [[ -z "${file}" ]]; then
        continue
    fi
    # Skips `#[cfg(test)]` blocks and comment-only lines, so only production code mentions are policed.
    zigshel_hits="$(awk -v file="${file}" '
        {
            if (in_test || $0 ~ /^#\[cfg\(test\)\]/) {
                if (!in_test) { in_test = 1; started = 0; depth = 0 }
                buf = $0
                opens = gsub(/\{/, "", buf)
                closes = gsub(/\}/, "", buf)
                if (opens > 0) { started = 1 }
                depth += opens - closes
                if (started ? depth <= 0 : ($0 ~ /;[[:space:]]*$/)) { in_test = 0 }
                next
            }
            if ($0 ~ /^[[:space:]]*\/\//) { next }
            if ($0 ~ /ZigShell/) { printf "%s:%d: %s\n", file, FNR, $0 }
        }
    ' "${file}")"
    if [[ -z "${zigshel_hits}" ]]; then
        continue
    fi
    if ! grep -qxF "${file}" <<< "${zigshel_allowlist}"; then
        echo "${zigshel_hits}" >&2
        echo "FAIL: Legacy ZigShell path mentioned outside the read-only allowlist. Read legacy data without writing it (see crates/multibot-core/src/zigshel_import.rs); if the new mention is strictly read-only, add \"${file}\" to zigshel_allowlist in scripts/verify.sh." >&2
        static_fail=1
    fi
done <<< "${zigshel_files}"

if (( static_fail != 0 )); then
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

echo "==> Running Clippy across the workspace (warnings as errors)..."
# --no-deps keeps patched third-party crates (patches/gpui-pre-windows) out of our lint gate.
cargo clippy --workspace --all-targets --no-deps -- -D warnings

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
