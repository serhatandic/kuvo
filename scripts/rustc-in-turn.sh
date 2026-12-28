#!/bin/sh
# Cargo's RUSTC_WRAPPER for an optimized build of the box: with many jobs, at most two of the
# crates that take gigabytes each compile at a time, only one of them the final kuvo-box, and
# everything else runs beside them. Cargo counts jobs, not memory: our largest crates take 2 to 5 GB
# each and the final one 7.5, so six at once, or two final ones, don't fit in 16 GB and swap. One
# waiting here holds up nothing it needs: Cargo starts a crate only when what it's built from is ready.
#
#   KUVO_BIG_TURNS   the folder of the turns' locks
#   KUVO_RUSTC_NEXT  a wrapper to compile through in turn (sccache), or nothing
set -eu
# The compiler's strip (rust-objcopy) finds the toolchain's LLVM only with its lib folder named, and
# macOS drops DYLD_ variables on the way through sh and lockf. Without it the programs keep their
# symbols, and Cargo only warns.
[ -n "${KUVO_RUSTC_LIB:-}" ] || KUVO_RUSTC_LIB=$("$1" --print sysroot)/lib
export KUVO_RUSTC_LIB
[ -z "${KUVO_RUSTC_NEXT:-}" ] || set -- "$KUVO_RUSTC_NEXT" "$@"
turns=${KUVO_BIG_TURNS:?}
case " $* " in
    *" --crate-name kuvo_box "*)
        # (The final one's own lock first, then a turn like the others'.)
        [ "${KUVO_FINAL_TURN:-}" = held ] ||
            KUVO_FINAL_TURN=held KUVO_RUSTC_NEXT='' exec lockf -k "$turns/final" "$0" "$@"
        ;;
    *" --crate-name kuvo_protocol "* | *" --crate-name kuvo_engine "* | *" --crate-name kuvo_agents "* | \
        *" --crate-name kuvo_peers "* | *" --crate-name kuvo_setup "* | *" --crate-name kuvo_services "* | \
        *" --crate-name kuvo_work "*) ;;
    *) export DYLD_LIBRARY_PATH="$KUVO_RUSTC_LIB"; exec "$@" ;;
esac
while :; do
    for turn in 1 2; do
        # (lockf answers 75 when another has the turn. rustc never does.)
        status=0
        lockf -k -s -t 0 "$turns/$turn" \
            /bin/sh -c 'export DYLD_LIBRARY_PATH="$KUVO_RUSTC_LIB"; exec "$@"' sh "$@" || status=$?
        [ "$status" = 75 ] || exit "$status"
    done
    sleep 0.2
done
