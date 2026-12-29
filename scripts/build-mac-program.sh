#!/bin/sh
# Compiles the Mac app's program (gpui/kuvo), which scripts/build-desktop-app.sh puts in the bundle.
# On its own, so that a release compiles it beside the box's programs (scripts/release.sh).
#
#   scripts/build-mac-program.sh <file>
#       VERSION     the version compiled into it (default 0.0.0: a local build)
#       GITHUB_SHA  the commit compiled into it, if any
#       NODE        the Node to read Cargo's answer with (default: node)
set -eu
umask 022
[ $# -eq 1 ] || { awk 'NR > 1 && /^set -eu/ { exit } NR > 1' "$0" >&2; exit 2; }
program=$1
case "$program" in /*) ;; *) program=$PWD/$program ;; esac
cd "$(dirname "$0")/.."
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
KUVO_APP_VERSION="${VERSION:-0.0.0}" ../scripts/heavy.sh rust sh -ec '
    ../scripts/sccache-server.sh
    cargo build --release --locked -p kuvo --bin kuvo
    target=$(cargo metadata --format-version 1 --no-deps --locked | "$1" -e "$3")
    test -x "$target/release/kuvo" || { echo "No kuvo at $target/release/kuvo" >&2; exit 1; }
    cp "$target/release/kuvo" "$2"
' sh "$NODE" "$program" 'process.stdout.write(JSON.parse(require("node:fs").readFileSync(0, "utf8")).target_directory)'
