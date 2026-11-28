#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../../../.."
win_tree="$(cargo tree -p multibot-desktop --target x86_64-pc-windows-msvc -f '{p}')"
if grep -qi 'gpui-fast' <<< "$win_tree"; then
    echo 'FAIL: gpui-fast in Windows graph' >&2
    exit 1
fi
grep 'gpui-pre-windows.*patches/gpui-pre-windows' <<< "$win_tree"
if grep -rnE 'NvOptimusEnablement|AmdPowerXpress' crates/ patches/; then
    echo 'FAIL: forbidden dGPU export' >&2
    exit 1
else
    status=$?
    [[ "$status" == 1 ]] || exit "$status"
fi
echo 'PASS: Windows DXGI patch graph and no dGPU exports'
