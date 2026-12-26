#!/bin/sh
# Called *inside* a Cargo lane. Share Cargo's intermediate build cache, not its
# exported artifacts (which include runnable binaries and remain in each checkout).
set -eu
lane=$1
shift
scripts=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)

# Only ordinary local development invocations in one of our two workspace roots.
# Packaging, cross builds, CI, custom Cargo settings and cargo clean stay as before.
# Clippy replaces our workspace wrapper with clippy-driver; other subcommands
# are also isolated until they have been checked with this cache.
case "$lane" in
    rust-box) workspace=box; limit=$((20 * 1024 * 1024)) ;;
    rust) workspace=gpui; limit=$((16 * 1024 * 1024)) ;;
    *) exit 64 ;;
esac
"$scripts/sccache-server.sh"
# Each crate's compile or lint has a limit of its own (one that never ends once took all memory).
limited="$scripts/compile-limit.sh"
case "${1:-}" in
    build|check|test|run) ;;
    *) exec "$limited" cargo "$@" ;;
esac
if [ "$(uname -s)" != Darwin ] ||
   [ "${CI:-}" != "" ] ||
   [ "${KUVO_SHARED_CARGO:-1}" = 0 ] ||
   [ "$(pwd -P)" != "$(dirname "$scripts")/$workspace" ] ||
   [ ! -f Cargo.toml ] ||
   [ "${CARGO_TARGET_DIR+x}${CARGO_BUILD_TARGET_DIR+x}${CARGO_BUILD_BUILD_DIR+x}${CARGO_BUILD_TARGET+x}${RUSTC_WORKSPACE_WRAPPER+x}${CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER+x}" != "" ]; then
    exec "$limited" cargo "$@"
fi
for arg do
    case "$arg" in
        --) break ;;
        --release|-r|--target|--target=*|--target-dir|--target-dir=*|--build-dir|--build-dir=*|--profile|--profile=*|--manifest-path|--manifest-path=*|--config|--config=*|--artifact-dir|--artifact-dir=*|--out-dir|--out-dir=*|-Z* )
            exec "$limited" cargo "$@" ;;
    esac
done

# Absolute wrapper path salts Cargo's workspace member filenames by checkout.
# Non-workspace path dependencies already include their absolute source path.
# Registry/git dependencies retain their ordinary (shared) fingerprints.
cache="$HOME/.kuvo-code/build/$lane"
mkdir -p "$cache"
# Cargo owns its build directory while running. All users of this cache enter
# through the same lane; plain cargo and explicit build directories are separate.
# Evict the cache as a unit, never individual files behind Cargo's fingerprints.
# Deleting a checkout's target/ cannot delete the shared cache or another binary.
free_space() { df -Pk "$cache" | awk 'END {print $4}'; }
prune_cache() {
    size=$(du -sk "$cache" | awk '{print $1}')
    if [ "$size" -gt "$limit" ] || [ "$(free_space)" -lt $((20 * 1024 * 1024)) ]; then
        echo "Pruning the $lane Cargo build cache" >&2
        rm -rf -- "$cache"
        mkdir -p "$cache"
    fi
}
prune_cache
if [ "$(free_space)" -lt $((20 * 1024 * 1024)) ]; then
    echo "Not enough free disk space for a shared Cargo build (need 20 GiB before starting)." >&2
    exit 1
fi

export CARGO_BUILD_BUILD_DIR="$cache"
export RUSTC_WORKSPACE_WRAPPER="$scripts/rustc-worktree.sh"
# Incremental caches are large and tied to individual checkouts; dependencies
# and unchanged workspace crates are already reused by Cargo.
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
# On macOS, debug info leaves object files beside each checkout's test binaries.
# Keep more builds between prunes. The test profile inherits dev, including
# explicit requests for debug info. Assertions and overflow checks stay on.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
# Cargo otherwise strips binaries after linking at debug=0. Avoid that extra
# pass (and rust-objcopy's missing libLLVM on the Mini's pinned toolchain).
export CARGO_PROFILE_DEV_STRIP="${CARGO_PROFILE_DEV_STRIP:-none}"
# Half the compile jobs and test threads when memory is already tight as the job starts (user 12-01:
# the Mini froze for ten minutes with a box build at full width beside nine agent sessions). With
# room, a job keeps every core, so it isn't slower. KUVO_HEAVY_TIGHT sets the threshold (% free).
free=$(sysctl -n kern.memorystatus_level 2>/dev/null || echo 100)
if [ "$free" -lt "${KUVO_HEAVY_TIGHT:-40}" ]; then
    half=$(( $(sysctl -n hw.ncpu 2>/dev/null || echo 12) / 2 ))
    export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$half}" RUST_TEST_THREADS="${RUST_TEST_THREADS:-$half}"
    echo "Memory is tight ($free% free): building with $CARGO_BUILD_JOBS jobs." >&2
fi
status=0
"$limited" cargo "$@" || status=$?
# The finished command has released Cargo's locks, and heavy.sh still owns
# the lane. If it was cancelled, the next job performs the same pruning.
prune_cache
exit "$status"
