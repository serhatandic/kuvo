#!/bin/sh
# Run Cargo from the caller's directory with the machine-wide Rust lane for this user.
set -eu
scripts=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
exec "$scripts/heavy.sh" rust "$scripts/cargo-worktree.sh" rust "$@"
