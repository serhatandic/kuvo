#!/bin/bash
# From the repository root: test-round.sh LOGS RUNNER N "crates" "scenarios" [N ...]
# RUNNER gets the usual round variables and runs in the pinned checkout.
set -eu
H=$(git rev-parse --verify HEAD)
W=$(cd "$1" && pwd -P)
runner=$2
shift 2
N=$1
valid_id() { [[ $1 =~ ^[0-9]+[a-z]?$ ]]; }
valid_id "$N" || exit 2
D=$W/after-$N
S=$D/summary.log
mkdir -p "$D"
echo "head=$H" | tee -a "$S"
# Reusing a round number must not let an earlier result stand in for this run.
start=$(wc -l < "$S")
snapshot=
finish() {
    local result=$?
    if [ -n "$snapshot" ]; then
        cd "$R" && git worktree remove --force "$snapshot" || echo "Snapshot cleanup failed: $snapshot" >&2
    fi
    if [ "$result" != 0 ]; then echo "ROUND exit=$result" >> "$S"; fi
    echo DONE >> "$S"
}
trap finish EXIT
fail() { echo "$*" | tee -a "$S" >&2; exit 1; }

# A batch is the union, in request order. Defaults apply once to the union.
CR= CO= merges=${WAIT:-$N}
set -f
while [ "$#" -gt 0 ]; do
    valid_id "$1" || fail "Invalid merge number $1"
    if [ "$1" != "$N" ]; then merges="$merges $1"; fi
    for c in ${2-}; do
        [[ $c =~ ^[a-zA-Z0-9_][a-zA-Z0-9_-]*$ ]] || fail "Invalid crate $c"
        case " $CR " in *" $c "*) ;; *) CR="${CR:+$CR }$c" ;; esac
    done
    for file in ${3-}; do
        [[ $file =~ ^[a-zA-Z0-9_][a-zA-Z0-9_.-]*$ ]] || fail "Invalid scenario $file"
        case " $CO " in *" $file "*) ;; *) CO="${CO:+$CO }$file" ;; esac
    done
    if [ "$#" -le 3 ]; then break; fi
    shift 3
done
set +f
case " $CR " in
    *" kuvo_agents "*|*" kuvo_peers "*|*" kuvo_engine "*|*" kuvo-box "*)
        case " $CO " in *" settings-everywhere "*) ;; *) CO="${CO:+$CO }settings-everywhere" ;; esac ;;
esac
if [ "${APP:-}" = 1 ]; then
    case " $CO " in *" app-routes "*) ;; *) CO="${CO:+$CO }app-routes" ;; esac
fi
case " $CR " in *" kuvo_store "*) ;; *) CR="${CR:+$CR }kuvo_store" ;; esac

# WAIT lets a repeat use the original merge's compile log. A commit made
# after this request cannot silently change what was tested.
for m in $merges; do
    valid_id "$m" || fail "Invalid merge number $m"
    log=$W/merge$m.log
    until grep -qE '^(done=1|merge=failed)$' "$log" 2>/dev/null; do sleep 1; done
    if ! grep -qx 'check=0' "$log" || ! grep -qx 'built=0' "$log" ||
        grep -qE '^(merge=failed|compile=failed|(check|built|appcheck|shipbox|shipapp|features|routes|waits)=[1-9])' "$log"; then
        fail "merge $m not green: not started"
    fi
    commit=$(sed -n 's/^merged=//p' "$log" | tail -1)
    if ! [[ $commit =~ ^[a-f0-9]{7,40}$ ]] || ! git merge-base --is-ancestor "$commit" "$H"; then
        fail "merge $m is outside the requested snapshot $H. Request a new round."
    fi
    python3 -I scripts/check-test-waits.py "$commit" "$H" || fail "merge $m has unexplained test waits"
done

R=$PWD
if [ "${SNAP:-1}" = 1 ]; then
    mkdir -p "$HOME/.kuvo-code-build"
    T=$(mktemp -d "$HOME/.kuvo-code-build/round-$N.XXXXXXXX")
    git worktree add --detach "$T" "$H" >"$D/snapshot.out" 2>&1 || { rmdir "$T" || :; fail "SNAPSHOT failed"; }
    snapshot=$T
    cd "$T"
    echo "snapshot $T" >> "$S"
fi
[ "$(git rev-parse HEAD)" = "$H" ] || fail "main moved before the round started"
prepare() { python3 -I scripts/round-build.py "$1" "$H" >"$D/$2" 2>&1; }
prepare routes route-shapes.out || fail "ROUTESHAPES failed"
if [ "${ONLY_APP:-}" = 1 ]; then APP=1; CR=; CO=; fi
if [ "${ONLY_APP:-}" != 1 ] || [ "${APPBOX:-1}" != 0 ]; then
    prepare box box.out || fail "BOX build FAILED"
    if [ "${APP:-}" = 1 ] && [ -n "$CR" ] && [ "${SNAP:-1}" = 1 ]; then
        # A parallel crate test can relink the default executable with fixture features.
        # (Its usual name in a debug folder: the tests tell a development build by that.)
        export KUVO_TEST_BOX_BIN="$T/box/target/round/debug/kuvo-box"
        mkdir -p "${KUVO_TEST_BOX_BIN%/*}"
        ln box/target/debug/kuvo-box "$KUVO_TEST_BOX_BIN"
    fi
fi
requested=$CO
CO=
for file in $requested; do
    if [ -f "protocol/conformance/$file.test.mjs" ]; then
        CO="${CO:+$CO }$file"
    else
        echo "no scenario file $file" >> "$S"
    fi
done
export W N D S H CR CO APP
status=0
bash "$runner" --pinned || status=$?
# Workers finish independently. Check every result, including a stream that
# stopped with exit zero before writing its last line.
awk -v start="$start" -v crates="$CR" -v files="$requested" -v app="${APP:-0}" -v helper="${HELPER_TESTS:-0}" '
    BEGIN {
        n = split(crates, a, " "); for (i=1; i<=n; i++) want["RUST " a[i]]=1
        n = split(files, a, " "); for (i=1; i<=n; i++) want["CONF " a[i]]=1
        if (app == 1) want["APP"]=1
        if (helper == 1) want["HELPER"]=1
    }
    NR <= start { next }
    /^(RUSTFAIL|APPFAIL|HELPERFAIL) / { bad=1 }
    /^(RUST [^ ]+|APP) exit=/ {
        job = ($1=="APP" ? $1 : $1 " " $2)
        seen[job]++
        if (substr($0, length(job)+2) !~ /^exit=0 passed=[1-9][0-9]* failed=0$/) bad=1
    }
    /^HELPER exit=/ {
        seen[$1]++
        if (!/^HELPER exit=0 Test run with [1-9][0-9]* tests? .*passed/) bad=1
    }
    /^CONF [^ ]+ exit=/ {
        seen[$1 " " $2]++
        if (!/^CONF [^ ]+ exit=0 pass [1-9][0-9]* fail 0 cancelled 0 skipped [0-9]+ (PASS|PARTIAL)( |$)/) bad=1
    }
    END {
        for (job in want) if (seen[job]!=1) {
            print (seen[job] ? "DUPLICATE" : "MISSING"), job
            bad=1
        }
        exit bad
    }
' "$S" >> "$S" || status=1
[ "$(git rev-parse HEAD)" = "$H" ] || fail "main moved during the round"
exit "$status"
