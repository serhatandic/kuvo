#!/bin/sh
# Cargo's RUSTC_WRAPPER for an optimized build of the box: as many final kuvo-box links at a time as
# this computer has memory for (at least one), at most two of the crates that take gigabytes each, a
# final one counted in, and everything else beside them. Cargo counts jobs, not memory: our largest
# crates take 2 to 5 GB each and a final link, with fat LTO, 10.5 (22 for Arm before rust-release.sh
# left out a pass: two of those on a 16 GB Mac swapped for 35 minutes without an end). One waiting
# here holds up nothing it needs: Cargo starts a crate only when what it's built from is ready.
#
#   KUVO_BIG_TURNS   the folder of the turns' locks
#   KUVO_MEMORY_GB   the memory to go by (this computer's unless set)
#   KUVO_RUSTC_NEXT  a wrapper to compile through in turn (sccache), or nothing
set -eu
# The compiler's strip (rust-objcopy) finds the toolchain's LLVM only with its lib folder named, and
# macOS drops DYLD_ variables on the way through sh and lockf. Without it the programs keep their
# symbols, and Cargo only warns.
[ -n "${KUVO_RUSTC_LIB:-}" ] || KUVO_RUSTC_LIB=$("$1" --print sysroot)/lib
export KUVO_RUSTC_LIB
[ -z "${KUVO_RUSTC_NEXT:-}" ] || set -- "$KUVO_RUSTC_NEXT" "$@"
turns=${KUVO_BIG_TURNS:?}
most=2
case " $* " in
    *" --crate-name kuvo_box "*)
        # (A final one's own turn first, then one like the others'.)
        memory=${KUVO_MEMORY_GB:-$(($(/usr/sbin/sysctl -n hw.memsize) / 1073741824))}
        # (10.5 GB measured for the arm64 Mac's and Linux x64's, and room for what else runs.)
        links=$((memory / 14))
        [ "$links" -ge 1 ] || links=1
        [ "$links" -le "$most" ] || most=$links
        link=1
        while [ -z "${KUVO_FINAL_TURN:-}" ]; do
            status=0
            KUVO_FINAL_TURN=held KUVO_RUSTC_NEXT='' lockf -k -s -t 0 "$turns/final-$link" "$0" "$@" || status=$?
            [ "$status" = 75 ] || exit "$status"
            link=$((link % links + 1))
            [ "$link" != 1 ] || sleep 0.2
        done
        ;;
    *" --crate-name kuvo_protocol "* | *" --crate-name kuvo_engine "* | *" --crate-name kuvo_agents "* | \
        *" --crate-name kuvo_peers "* | *" --crate-name kuvo_setup "* | *" --crate-name kuvo_services "* | \
        *" --crate-name kuvo_work "*) ;;
    *) export DYLD_LIBRARY_PATH="$KUVO_RUSTC_LIB"; exec "$@" ;;
esac
while :; do
    turn=0
    while [ "$turn" -lt "$most" ]; do
        turn=$((turn + 1))
        # (lockf answers 75 when another has the turn. rustc never does.)
        status=0
        lockf -k -s -t 0 "$turns/$turn" \
            /bin/sh -c 'export DYLD_LIBRARY_PATH="$KUVO_RUSTC_LIB"; exec "$@"' sh "$@" || status=$?
        [ "$status" = 75 ] || exit "$status"
    done
    sleep 0.2
done
