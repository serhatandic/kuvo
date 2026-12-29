#!/bin/sh
# Before a Cargo build: if Cargo compiles through sccache, have its shared server running with the
# system's temporary folder. The first compile starts one otherwise, and the server keeps that
# caller's TMPDIR for every later build on this computer, even once the folder is deleted.
# One already running is left as it is (sccache says its address is in use, and stops nothing).
# Only the server gets this TMPDIR, the build keeps its own. Never fails a build.
#
#   scripts/sccache-server.sh wrapper   only says which wrapper Cargo would compile through, if any
set -u

# The wrapper Cargo would use, in its order. Set but empty turns it off.
if [ "${RUSTC_WRAPPER+x}" ]; then
    wrapper=$RUSTC_WRAPPER
elif [ "${CARGO_BUILD_RUSTC_WRAPPER+x}" ]; then
    wrapper=$CARGO_BUILD_RUSTC_WRAPPER
else
    wrapper=$(sed -n "s/^[[:space:]]*\(build\.\)\{0,1\}rustc-wrapper[[:space:]]*=[[:space:]]*[\"']\([^\"']*\)[\"'].*/\2/p" \
        "${CARGO_HOME:-${HOME:-}/.cargo}/config.toml" 2>/dev/null | head -n 1)
fi
[ "${1:-}" != wrapper ] || { printf '%s\n' "$wrapper"; exit 0; }
case "$wrapper" in sccache | */sccache) ;; *) exit 0 ;; esac

tmp=
[ "$(uname -s)" != Darwin ] || tmp=$(/usr/bin/getconf DARWIN_USER_TEMP_DIR 2>/dev/null)
[ -n "$tmp" ] && [ -d "$tmp" ] || tmp=/tmp
TMPDIR=$tmp "$wrapper" --start-server </dev/null >/dev/null 2>&1
exit 0
