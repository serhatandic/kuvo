#!/bin/bash
# Usage: scripts/windows-box-check.sh <worktree> <item> --conformance <native-bin> <wsl-bin> [areas…]
# Build the unsigned binaries with --features agent-runtime-fixture to run every stand-in case.
# Legacy TypeScript checks: <worktree> <item> [--wsl] [test files…]
set -eu
here=$(cd "$(dirname "$0")" && pwd -P)
if [[ "${3:-}" == --conformance ]]; then
    [[ $# -ge 5 ]] || { echo "Supply unsigned native and WSL binaries." >&2; exit 64; }
    root=$1 item=$2 native=$4 linux=$5
    shift 5
    lane="${KUVO_HEAVY_SH:-$here/heavy.sh}"
    win=0 wsl=0
    "$lane" pc python3 "$here/windows-checks/transfer.py" conformance "$root" "$item-native" "$native" "$@" || win=$?
    "$lane" pc python3 "$here/windows-checks/transfer.py" conformance "$root" "$item-wsl" --wsl "$linux" "$@" || wsl=$?
    printf 'Suite exit status: native Windows %s; WSL %s\n' "$win" "$wsl"
    ((win == 0 && wsl == 0))
else
    exec "$here/windows-checks/check.sh" box "$@"
fi
