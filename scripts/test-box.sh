#!/bin/sh
# Run selected Rust box scenarios; the older source test suites are frozen.
set -eu
cd "$(dirname "$0")/.."
[ "$#" -gt 0 ] || { echo "Usage: scripts/test-box.sh -p <crate> [--test <scenario>] [cargo test arguments]" >&2; exit 2; }
exec scripts/cargo-box.sh test --locked "$@"
