#!/bin/sh
# Cargo's RUSTC_WRAPPER for an optimized build of the box: as many final kuvo-box links at a time as
# this computer has memory for (at least one), at most two of the crates that take gigabytes each, a
# final one counted in, and everything else beside them. Cargo counts jobs, not memory: our largest
# crates take 2 to 5 GB each and a final link, with fat LTO, 10.5 (22 for Arm before rust-release.sh
# left out a pass: two of those on a 16 GB Mac swapped for 35 minutes without an end). One waiting
# here holds up nothing it needs: Cargo starts a crate only when what it's built from is ready.
#
# Cargo takes the systems of one build forward together, so a first link would come late and all six
# then run one after another with nothing beside them. So a link that waits goes before the crates
# that do, and the crates of an earlier system before a later one's (scripts/rustc-turns.py). The Mac
# app (the crate kuvo), which a release compiles beside the box, takes its turns among them.
#
#   KUVO_BIG_TURNS        the folder of the turns
#   KUVO_BUILD_ORDER      the targets, in the order they should be finished in
#   KUVO_FAILED_COMPILES  a file that gets the crate and target of each compile that failed. Those
#                         that still wait then give up, and Cargo ends.
#   KUVO_MEMORY_GB        the memory to go by (this computer's unless set)
#   KUVO_RUSTC_NEXT       a wrapper to compile through in turn (sccache), or nothing
set -eu
# The compiler's strip (rust-objcopy) finds the toolchain's LLVM only with its lib folder named, and
# macOS drops DYLD_ variables on the way through sh and python3. Without it the programs keep their
# symbols, and Cargo only warns.
[ -n "${KUVO_RUSTC_LIB:-}" ] || KUVO_RUSTC_LIB=$("$1" --print sysroot)/lib
export KUVO_RUSTC_LIB
: "${KUVO_BIG_TURNS:?}"
[ -z "${KUVO_RUSTC_NEXT:-}" ] || set -- "$KUVO_RUSTC_NEXT" "$@"
turns=$(dirname "$0")/rustc-turns.py
case " $* " in
    *" --crate-name kuvo_box "*) exec python3 -I "$turns" link "$@" ;;
    *" --crate-name kuvo_protocol "* | *" --crate-name kuvo_engine "* | *" --crate-name kuvo_agents "* | \
        *" --crate-name kuvo_peers "* | *" --crate-name kuvo_setup "* | *" --crate-name kuvo_services "* | \
        *" --crate-name kuvo_work "* | *" --crate-name kuvo "*) exec python3 -I "$turns" large "$@" ;;
esac
export DYLD_LIBRARY_PATH="$KUVO_RUSTC_LIB"
[ -n "${KUVO_FAILED_COMPILES:-}" ] || exec "$@"
answer=0
"$@" || answer=$?
[ "$answer" = 0 ] || python3 -I "$turns" failed "$answer" "$@"
exit "$answer"
