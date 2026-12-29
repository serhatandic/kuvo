#!/bin/sh
# Compiles the Mac app's program (gpui/kuvo), which scripts/build-desktop-app.sh puts in the bundle.
# On its own, so that a release compiles it beside the box's programs (scripts/release.sh).
#
#   scripts/build-mac-program.sh <file>
#       VERSION     its version (default 0.0.0: a local build)
#       GITHUB_SHA  the commit it's built from, for a release (the private feed's too). Then neither is
#                   compiled in: both are written into the finished program (scripts/stamp-programs.py),
#                   so a release of source that's compiled already compiles nothing again.
#       KUVO_BIG_TURNS  a folder of turns to share with a build of the box beside this one
#                   (scripts/rustc-in-turn.sh), so that both together keep to this Mac's memory
#       NODE        the Node to read Cargo's answer with (default: node)
set -eu
umask 022
[ $# -eq 1 ] || { awk 'NR > 1 && /^set -eu/ { exit } NR > 1' "$0" >&2; exit 2; }
program=$1
case "$program" in /*) ;; *) program=$PWD/$program ;; esac
cd "$(dirname "$0")/.."
root=$PWD commit=${GITHUB_SHA:-} version=${VERSION:-0.0.0}
unset GITHUB_SHA KUVO_APP_VERSION
[ -n "$commit" ] || export KUVO_APP_VERSION="$version"
NODE="${NODE:-node}"

# Rust where gpui/README.md keeps it, when it isn't on the PATH already.
if ! command -v cargo >/dev/null 2>&1; then
    export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.kuvo-code/tools/rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.kuvo-code/tools/cargo}"
    PATH="$CARGO_HOME/bin:$PATH"
    command -v cargo >/dev/null 2>&1 || { echo "scripts/build-mac-program.sh needs Rust: gpui/README.md, Setting up." >&2; exit 1; }
fi
command -v "$NODE" >/dev/null 2>&1 || { echo "scripts/build-mac-program.sh needs Node: install it, or name one with NODE=." >&2; exit 1; }

# Copied while still holding the Rust slot, before another build can replace it. Ask Cargo where it
# built, including when the caller sets a target directory.
cd gpui
# shellcheck disable=SC2016 # Expand arguments inside the locked shell.
../scripts/heavy.sh rust sh -ec '
    ../scripts/sccache-server.sh
    target=$(cargo metadata --format-version 1 --no-deps --locked | "$1" -e "$3")
    linked=../scripts/linked-programs.py
    if [ -n "$4" ]; then mkdir -p "$target"; python3 -I "$linked" begin "$target/release-starts.json" "$5"; fi
    if [ -n "${KUVO_BIG_TURNS:-}" ]; then
        KUVO_RUSTC_NEXT=$(../scripts/sccache-server.sh wrapper)
        RUSTC_WRAPPER=$(cd ../scripts && pwd -P)/rustc-in-turn.sh
        export KUVO_RUSTC_NEXT RUSTC_WRAPPER
    fi
    cargo build --release --locked -p kuvo --bin kuvo
    test -x "$target/release/kuvo" || { echo "No kuvo at $target/release/kuvo" >&2; exit 1; }
    if [ -n "$4" ]; then python3 -I "$linked" check "$target/release-starts.json" "$5" "$target/release/kuvo"; fi
    cp "$target/release/kuvo" "$2"
' sh "$NODE" "$program" 'process.stdout.write(JSON.parse(require("node:fs").readFileSync(0, "utf8")).target_directory)' "$commit" "$root"
[ -z "$commit" ] || python3 -I ../scripts/stamp-programs.py "$commit" "$version" "$program"
