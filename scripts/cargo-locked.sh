#!/bin/sh
# Run Cargo from the caller's directory with the machine-wide Rust lane for this user.
set -eu
scripts=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

# A test run keeps away from the real Kuvo Code, as `cargo-box.sh` does: a temporary folder that's
# Kuvo Code's is swapped for the system's, since a box treats one as its own.
case "${1-}" in
test | nextest)
	case "${TMPDIR-}/" in
	*/.kuvo-code/* | */run.kuvo.code*/*)
		if [ "$(uname)" = Darwin ]; then TMPDIR=$(/usr/bin/getconf DARWIN_USER_TEMP_DIR); else TMPDIR=/tmp; fi
		export TMPDIR
		;;
	esac
	if [ "$(uname)" = Darwin ] && [ -f Cargo.toml ] && command -v node >/dev/null; then
		exec node "$scripts/cargo-tests.mjs" rust "$@"
	fi
	;;
esac
exec "$scripts/heavy.sh" rust "$scripts/cargo-worktree.sh" rust "$@"
