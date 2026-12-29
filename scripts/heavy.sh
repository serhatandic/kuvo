#!/bin/sh
# Runs a heavy job (a build, a test run) once this Mac has room for it:
#
#   scripts/heavy.sh <mac|mac-build|box|rust|rust-box|observe|pc|lokum> <command> [arguments…]
#
# COMPAT(2027-03-11): Keep the old mac lane until no supported checkout calls it.
#   mac        the legacy single-slot lane for older callers
#   mac-build  desktop bundles and Swift helper builds or tests. Two slots.
#   box        compiled Rust tests, conformance (node --test) and runs on a test machine. Two to four slots.
#              Cargo commands (including in shell wrappers) belong
#              in their own lane; match whole command words, not quoted test-name patterns.
#   rust       Desktop Cargo builds, test compilation and shots. One slot across all checkouts.
#   rust-box   Box Cargo builds and test compilation. Up to three different targets.
#   observe    One passive measurement or long watch. It holds no test slot.
#   pc         Runs on the shared Windows PC and its WSL. One slot: sessions queue for the one PC.
#   lokum      Runs on lokum, the shared Linux test server (one Kuvo test container at a time:
#              --cpus=1 --memory=1g --rm). One slot.
#
# pc and lokum do their work on another computer, so, unlike the others, they never wait for this
# Mac's memory or load, and their command runs at normal priority (it only waits for and starts a
# remote command). They are not Cargo lanes: Cargo never runs under them (a command that is cargo is
# refused).
#
# Each slot runs one job at a time. Each Cargo output folder has a single writer.
# mac-build has two slots, box up to four, rust-box up to three. All other lanes have one. Each job waits on
# its slot's lock in this user's own temporary folder (getconf's, not $TMPDIR, which a caller may point
# elsewhere). Jobs of different kinds run side by side. Before it joins its lane's line, a new job waits while the Mac is thrashing: swapping more than
# KUVO_HEAVY_SWAP MB a second (10 unless set) or its memory pressure critical, for
# KUVO_HEAVY_MEMORY_WAIT_FOR (2 minutes) at most (below; KUVO_HEAVY_MEMORY=0 for never). It waits
# for a busy Mac (its load over the last minute above KUVO_HEAVY_LOAD) or for less than
# KUVO_HEAVY_MEMORY% of memory available only when those are set: on the Mini, with a dozen
# sessions, both were true all day, so jobs only waited. These waits happen before a job holds its lane's lock.
#
# mac-build has two slots the same way, for every caller (no older script says mac-build, so there is
# no one to keep apart): slot 1 is kuvo-code-heavy-mac-build-<uid>.lock, slot 2
# kuvo-code-heavy-mac-build-2-<uid>.lock, and a job takes whichever is free first. It finds out which
# in KUVO_HEAVY_SLOT (1 or 2) and KUVO_HEAVY_BUILD_SUFFIX ("-1" or "-2"): build in
# KuvoShared-MacBuild$KUVO_HEAVY_BUILD_SUFFIX. Neither slot uses KuvoShared-MacBuild itself, which a
# COMPAT(2027-03-11): Coordinate old and new build locks until no supported checkout runs an old heavy.sh.
# legacy caller may still build in, so
# nothing builds twice in one folder. (A package's .build and a checkout's build/ are its own to each
# checkout.) Never start a build in a folder that isn't the slot's.
#
# At 05:56 on the Mini 17 of 18 waiting commands used cargo-worktree.sh. The
# shared cache was 15 GiB (12.55 GiB in Kuvo libraries). A dependency seed
# measured 1.51 GiB with rsync, about 3.03 GiB for both. Keep each checkout
# on its previous cache. Cargo itself checks freshness, even for a likely
# no-op. A busy target never costs a second slot. After two minutes stop
# passing it. A release or an unknown writer drains the lane first.
#
# box keeps kuvo-code-heavy-box-<uid>.lock and kuvo-code-heavy-box-2-<uid>.lock. Only the
# first ticket can take -3- or -4-, and only if both original slots are busy. All copies still
# see the same two-slot tickets. An older waiter may need one of the first two, so nobody
# behind it can use extra capacity until it takes its turn. Running jobs always finish.
# KUVO_HEAVY_SLOT is 1 through 4. No build suffix: each test uses isolated homes, port 0,
# sockets inside those homes and read-only build inputs.
# On the 12-core, 16 GiB Mini, both slots busy and 15 waiting, we saw load 5.28 and 78%
# available. Leave at least two cores and 40% memory free for spikes. A release link alone
# can use 22 GB, so don't admit extra jobs during a release even before pressure rises.
#
# Jobs waiting for a lane wait in line, in its queue (kuvo-code-heavy-<kind>-<uid>.queue): first come,
# first served, except that a high-priority job goes before every normal one waiting (and after the
# high ones that came before it). It never stops or holds up a job already running: it only gets the
# next free slot. Whoever looks at the queue or changes it does so under its guard lock, one at a
# time, and a slot given to a job is its claim until its `lockf` holds it, so no job that came later
# slips in between (nor waits, told not to). A job that's gone (killed, even) leaves the line. A living
# waiter keeps its place even when a busy computer delays its next look. Older copies of this
# helper (another checkout's) don't queue: they wait on a slot's lock, as before, and take it the moment it frees, before the jobs in
# line, which look once a second. The order holds among these.
#
# A job inside one that holds its kind's lock already (a test run its caller started with this
# helper, in any slot) runs at once. So does one under the single lock every heavy job took before
# (kuvo-code-heavy-<uid>.lock). Its day is over (KUVO_HEAVY_OLD_UNTIL, the last day a job took it
# as it ran, so one in an older checkout couldn't start beside it): kinds run side by side.
#
#   scripts/heavy.sh --holds <kind>   whether this runs inside such a job already (exit 0), for
#                                     a script that takes its turn itself
#
#   KUVO_HEAVY_PRIORITY=high  release builds only, before normal jobs waiting in line
#   KUVO_HEAVY_WAIT=0   don't wait: say what it would wait for (a job running, or one in line before
#                       it with a slot free), and exit 75, without waiting for a job (for the
#                       queue's guard, two seconds at most)
#   KUVO_HEAVY_DIR      where the locks are (for the helper's own tests)
#
# Jobs run at normal priority. KUVO_HEAVY_LOW=1 restores low priority for jobs and their
# children (a job inside another gets it too). macOS:
# `taskpolicy -c utility nice -n 20`, utility QoS at the lowest nice: below the box's own processes,
# at default priority, which win over it, but on every core. Not background QoS (`taskpolicy -b`,
# as before #557): on Apple silicon that runs only on the efficiency cores, with its I/O throttled,
# and a cold Swift package build took 87 s under it against 49 s at utility and nice 20 on an idle Mini
# (six of its twelve cores efficiency ones), while a stand-in for the box (six CPU-bound processes
# at default priority) took 3.6 s alone, 3.5 s beside the background build, 4.4 s beside the utility
# one at nice 20 and 7 s beside one at utility alone (tried with xcodebuild builds and tests, and swift test). Linux: `nice -n 15 ionice -c3` (just `nice -n 15` without
# ionice). A job on an idle Mac runs as fast as ever; on a busy one it gives way.
#
# Jobs of the Xcode lanes (mac and mac-build) build with Xcode's compilation cache,
# one for every checkout's builds (scripts/xcode-cache.sh, beside this copy): content-addressed, so
# a build in a new worktree replays what an earlier build of the same code compiled, wherever it was,
# and never what another branch's code made. Their xcodebuild gets it through XCODE_XCCONFIG_FILE
# (unless the caller has one); KUVO_XCODE_CACHE=0 builds without it.
#
# Every job has a time limit, so one that hangs can't hold its kind's turn for hours: past it, the
# job is stopped (its process group, as below: TERM, then KILL), it says what was running, and
# heavy.sh exits 124. The clock starts when the command does: not while it waits in line for its
# slot (for as long as that takes), nor while it waits for room on the Mac. Generous, per kind: mac 45
# minutes, mac-build 90 (a build, a package's tests), box 40 (the
# box's suites), rust, rust-box and observe 90, pc 60, lokum 30.
#
#   KUVO_HEAVY_LIMIT    this job's limit instead: 90m, 600s, 2h, or plain minutes; 0 for none
#
# A job inside one of its kind runs within that one's limit. Another kind may only start immediately,
# never queue under the first. In a terminal a non-Rust job has no limit. Older copies of this helper
# start their jobs with no limit, and take turns with these as before.
#
# The canonical copy runs jobs when it supports their lane (--supports-<lane>: rust, rust-box, observe, pc and
# lokum; an older copy that doesn't know a lane fails the probe, so it never gets that lane's jobs;
# status goes to it only when it supports every lane): $HOME/Projects/kuvo-ai/scripts/heavy.sh (or
# KUVO_HEAVY_CANONICAL). Any other copy (a worktree's, a checkout of an older commit's) that finds it
# there hands the job to it at once, with the same arguments and environment, so a fix to how jobs
# take turns reaches every caller, whichever checkout it runs from. KUVO_HEAVY_CANONICAL= (empty)
# runs the copy itself, for the helper's own tests and for trying a change to it.
#
#   scripts/heavy.sh status   a line for each lane: who holds each slot, since when, whether its
#                             command runs, and how many wait in line, the longest since when
#
# A job that holds a slot starts its command at once: nothing in this copy waits while it holds a
# lane's lock. Each job says so in its lane's queue folder (holder-<slot>: its pid, when it took the
# slot and when its command started, and its folder), which status reads; a holder that says
# nothing is an older copy, and status looks at what it runs instead. Every job that waits in line
# says, once, when its slot's holder has held it for 2 minutes without its command running.
set -eu

# A worktree with a new lane can use it before the canonical copy gets it.
case "${1:-}" in --supports-rust | --supports-rust-box | --supports-pc | --supports-lokum | --supports-observe) exit 0 ;; esac

# Not the canonical copy: the job is the canonical copy's (once: that one never hands it on).
CANONICAL="${KUVO_HEAVY_CANONICAL-$HOME/Projects/kuvo-ai/scripts/heavy.sh}"
if [ -n "$CANONICAL" ] && [ -z "${KUVO_HEAVY_HANDED:-}" ] && [ -f "$CANONICAL" ] && ! [ "$0" -ef "$CANONICAL" ]; then
    case "${1:-}:${2:-}" in
        status:)
            if /bin/sh "$CANONICAL" --supports-rust-box >/dev/null 2>&1 &&
                /bin/sh "$CANONICAL" --supports-pc >/dev/null 2>&1 &&
                /bin/sh "$CANONICAL" --supports-lokum >/dev/null 2>&1 &&
                /bin/sh "$CANONICAL" --supports-observe >/dev/null 2>&1; then
                KUVO_HEAVY_HANDED=1 exec /bin/sh "$CANONICAL" "$@"
            fi
            ;;
        observe:* | --holds:observe)
            if /bin/sh "$CANONICAL" --supports-observe >/dev/null 2>&1; then
                KUVO_HEAVY_HANDED=1 exec /bin/sh "$CANONICAL" "$@"
            fi
            ;;
        rust-box:* | --holds:rust-box)
            if /bin/sh "$CANONICAL" --supports-rust-box >/dev/null 2>&1; then
                KUVO_HEAVY_HANDED=1 exec /bin/sh "$CANONICAL" "$@"
            fi
            ;;
        pc:* | --holds:pc)
            if /bin/sh "$CANONICAL" --supports-pc >/dev/null 2>&1; then
                KUVO_HEAVY_HANDED=1 exec /bin/sh "$CANONICAL" "$@"
            fi
            ;;
        lokum:* | --holds:lokum)
            if /bin/sh "$CANONICAL" --supports-lokum >/dev/null 2>&1; then
                KUVO_HEAVY_HANDED=1 exec /bin/sh "$CANONICAL" "$@"
            fi
            ;;
        rust:* | --holds:rust)
            if /bin/sh "$CANONICAL" --supports-rust >/dev/null 2>&1; then
                KUVO_HEAVY_HANDED=1 exec /bin/sh "$CANONICAL" "$@"
            fi
            ;;
        *) KUVO_HEAVY_HANDED=1 exec /bin/sh "$CANONICAL" "$@" ;;
    esac
fi
# (What it runs hands its jobs on again: a job inside this one may be another checkout's.)
unset KUVO_HEAVY_HANDED

usage() {
    echo "Usage: scripts/heavy.sh <mac|mac-build|box|rust|rust-box|observe|pc|lokum> <command> [arguments…], or --holds <kind>, or status" >&2
    exit 64
}

# How long ago, said short.
ago() { if [ "$1" -ge 3600 ]; then echo "$(($1 / 3600))h$((($1 % 3600) / 60))m"; elif [ "$1" -ge 60 ]; then echo "$(($1 / 60))m"; else echo "$1s"; fi; }

# Who holds slot $2 of a lane (its lock $1, its queue folder $3), in `slot_said`, and in `idle` whether
# its command isn't running (since `idle_from`, when its own say tells): its own say (holder-<slot>, which this copy writes), or, from an older
# copy, which says nothing, what runs under it (only `sleep`: it waits for room under the lock).
# Empty when the slot is free.
describe_slot() {
    slot_said=
    idle=
    idle_from=
    if lockf -ks -t 0 "$1" true 2>/dev/null; then
        if [ -f "$1.running" ] && ! lockf -ks -t 0 "$1.running" true 2>/dev/null; then
            slot_said="stopping its command"
        fi
        return 0
    fi
    pid=$(lsof -t "$1" 2>/dev/null | head -n 1)
    now=$(date +%s)
    if [ -f "$3/holder-$2" ] && read -r _ holder taken started folder < "$3/holder-$2" 2>/dev/null &&
        [ "$holder" = "${pid:-$holder}" ] && kill -0 "$holder" 2>/dev/null; then
        if [ "${started:-0}" -gt 0 ]; then
            slot_said="pid $holder ($folder), held $(ago $((now - taken))), running $(ago $((now - started)))"
        else
            idle=1
            idle_from=$taken
            slot_said="pid $holder ($folder), held $(ago $((now - taken))), not running its command"
        fi
    elif [ -n "$pid" ]; then
        inner=$(pgrep -P "$pid" 2>/dev/null | head -n 1)
        kids=$(pgrep -l -P "${inner:-0}" 2>/dev/null | awk '{ print $2 }' | sort -u | tr '\n' ' ')
        since=$(ps -o etime= -p "$pid" 2>/dev/null | tr -d ' ' || true)
        case "$kids" in
            "" | "sleep ")
                idle=1
                slot_said="pid $pid (an older heavy.sh)${since:+, held for $since}, not running its command: it waits for room under the lock"
                ;;
            *) slot_said="pid $pid (an older heavy.sh)${since:+, held for $since}, running" ;;
        esac
    else
        slot_said="held (lsof can't say by whom)"
    fi
}

DIR="${KUVO_HEAVY_DIR:-$(getconf DARWIN_USER_TEMP_DIR 2>/dev/null || echo /tmp/)}"
DIR="${DIR%/}"
uid=$(id -u)

# Same naming for status, handoff and nested commands. Slot 1 has no number in its name.
lane_slots() {
    case "$1" in
        box) numbers="1 2 3 4" ;;
        rust-box) numbers="1 2 3" ;;
        mac-build) numbers="1 2" ;;
        *) numbers=1 ;;
    esac
    prefix="$DIR/kuvo-code-heavy-$1"
}
slot_lock() {
    if [ "$1" = 1 ]; then lock="$prefix-$uid.lock"; else lock="$prefix-$1-$uid.lock"; fi
}

# A build says whether it is a release on the second line of its holder file. A build from
# an older checkout or still starting has no such word. Leave it room too. Check the lock,
# since a holder file stays after a job ends, and a cancelled compiler may still be stopping.
build_hold() {
    for build in rust-box rust-box-2 rust-box-3 rust mac-build mac-build-2 mac; do
        file="$DIR/kuvo-code-heavy-$build-$uid.lock"
        [ -f "$file" ] || continue
        if lockf -ks -t 0 "$file" true; then
            [ ! -f "$file.running" ] || lockf -ks -t 0 "$file.running" true || { echo "build stopping"; return; }
            continue
        fi
        case "$build" in
            rust-box-2|rust-box-3) record="$DIR/kuvo-code-heavy-rust-box-$uid.queue/holder-${build##*-}" ;;
            mac-build-2) record="$DIR/kuvo-code-heavy-mac-build-$uid.queue/holder-2" ;;
            *) record="${file%.lock}.queue/holder-1" ;;
        esac
        if [ -f "$record" ] && { read -r _ parent _ && read -r mode; } < "$record" &&
            kill -0 "$parent" 2>/dev/null; then
            [ "$mode" = ordinary ] && continue
            echo "release build"
        else
            echo "build"
        fi
        return
    done
}

box_hold() {
    reason=$(sysctl -n hw.ncpu kern.memorystatus_level kern.memorystatus_vm_pressure_level vm.loadavg 2>/dev/null |
        awk 'NR == 1 { cores = $1 } NR == 2 { free = $1 } NR == 3 { pressure = $1 }
             NR == 4 { load = $2 }
             END {
                 if (cores !~ /^[0-9]+$/ || free !~ /^[0-9]+$/ || pressure !~ /^[0-9]+$/ || load !~ /^[0-9]+([.][0-9]+)?$/) print "unknown"
                 else if (pressure != 1) print "pressure"
                 else if (free < 40) print "memory"
                 else if (load >= cores - 2) print "load"
             }')
    if [ -n "$reason" ]; then echo "$reason"; return; fi
    # Old compilers still in line write "swapping" for a single page-in.
    # Only a measured rate above the threshold should hold up new ones.
    case "$1" in
        */kuvo-code-heavy-rust-box-*.queue) marker=swap-rate ;;
        *) marker=swapping ;;
    esac
    if [ -f "$1/$marker" ] && read -r at < "$1/$marker" && [ "$(date +%s)" -lt "$((at + 3))" ]; then
        echo "swap"
        return
    fi
    build_hold
}

# Describe a writer once, before queueing. Cargo's exported target and, if
# different, its intermediate build folder must BOTH be free. Unknown shell
# commands, custom configurations and releases keep the original exclusive turn.
rust_plan() {
    [ "$build_mode" = ordinary ] || return 0
    case "$1" in
        */cargo-worktree.sh) [ "${2-}" = rust-box ] || return 0
            scripts=$(CDPATH="" cd -- "$(dirname "$1")" && pwd -P) || return 0
            shift 2 ;;
        cargo|*/cargo) scripts=; shift ;;
        *) return 0 ;;
    esac
    case "${1-}" in build|test|check|run) ;; *) return 0 ;; esac
    target=${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-}}
    build=${CARGO_BUILD_BUILD_DIR:-}
    case "$target$build" in *'{'*|*'}'*) return 0 ;; esac
    custom=
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --) break ;;
            --manifest-path|--manifest-path=*)
                case "$1" in --manifest-path) shift; manifest=${1-} ;; *) manifest=${1#*=} ;; esac
                [ "$manifest" -ef Cargo.toml ] || return 0
                custom=1 ;;
            --config|--config=*)
                case "$1" in --config) shift; setting=${1-} ;; *) setting=${1#*=} ;; esac
                case "$setting" in net.offline=true|net.offline=false|build.jobs=[1-9]) custom=1 ;; *) return 0 ;; esac ;;
            --target-dir) shift; target=${1-} ;;
            --target-dir=*) target=${1#*=} ;;
            --release|-r|--build-dir*|--target|--target=*|--profile*|--artifact-dir*|--out-dir*|-Z*) return 0 ;;
        esac
        shift
    done
    [ -z "${CI:-}${CARGO_BUILD_TARGET:-}${RUSTC_WORKSPACE_WRAPPER:-}${CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER:-}" ] || return 0
    pool=local
    if [ -z "$target" ]; then
        [ -n "$scripts" ] && [ "$(pwd -P)" = "${scripts%/*}/box" ] && [ -f Cargo.toml ] || return 0
        target=$PWD/target
        if [ "${KUVO_SHARED_CARGO:-1}" != 0 ] && [ -z "$build$custom" ]; then pool=shared; fi
    fi
    # Resolve symlinked parents even when Cargo has yet to create the
    # final directory. Store opaque folder keys only.
    python3 -I - "$pool" "$target" "${build:-$target}" <<'PY'
import hashlib, os, re, sys
# Cargo configuration may redirect even a default build. Leave such
# checkouts on the original exclusive path.
from pathlib import Path
for folder in [Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")),
               *(p / ".cargo" for p in (Path.cwd(), *Path.cwd().parents))]:
    for name in ("config", "config.toml"):
        file = folder / name
        if file.is_file() and re.search(r"(?:target-dir|build-dir|include)\s*=", file.read_text()):
            sys.exit()
def key(path):
    path = os.path.realpath(path).casefold()
    return hashlib.sha256(os.fsencode(path)).hexdigest()
# A manually chosen cache path must also exclude its automatic users.
home = os.path.expanduser("~")
reserved = {key(home + "/.kuvo-code/build/rust-box")}
reserved.update(key(home + "/.kuvo-code-build/heavy-rust-box-" + i) for i in "23")
outputs = [key(folder) for folder in sys.argv[2:]]
if reserved.isdisjoint(outputs):
    print(sys.argv[1], *outputs)
PY
}

# COMPAT(2027-03-11): A waiting pre-upgrade shell knows only slot one.
# It will re-open THIS helper under lockf. Reserve slot one for it, even
# while letting other checkouts use separate warm caches. An unrecognized
# command, a release or a different copy of the helper remains a barrier.
old_compile_waiter() {
    case "$1" in 1-*) ;; *) return 1 ;; esac
    old=${1%-*}
    command=$(ps -ww -p "${old##*-}" -o command= 2>/dev/null) || return 1
    case "$command " in
        *" --release "*|*" -r "*|*" --profile"*|*" --config"*|*" --target"*|*" --manifest-path"*|*" --build-dir"*) return 1 ;;
        "/bin/sh $0 rust-box "*/cargo-worktree.sh" rust-box build "*|\
        "/bin/sh $0 rust-box "*/cargo-worktree.sh" rust-box test "*|\
        "/bin/sh $0 rust-box "*/cargo-worktree.sh" rust-box check "*|\
        "/bin/sh $0 rust-box "*/cargo-worktree.sh" rust-box run "*) return 0 ;;
        *) return 1 ;;
    esac
}

# An old waiter has finally taken slot one. Only now do we know the actual
# target and environment. New requests cannot enter until writer-1 is
# published. Resolve any conflict with an existing claim or a stopping
# compiler first. Never cancel or requeue a job during the transition.
old_compile_handoff() {
    plan=$(rust_plan "$@" 2>/dev/null) || plan=
    read -r pool target build <<EOF
${plan:-exclusive - -}
EOF
    for other in 2 3; do
        file="$prefix-$other-$uid.lock"
        while :; do
            if [ -s "$QUEUE/writer-$other" ] &&
                read -r writer type key cache < "$QUEUE/writer-$other" &&
                [ "$pool" != exclusive ] && [ "$type" != exclusive ] &&
                [ "$target" != "$key" ] && [ "$target" != "$cache" ] &&
                [ "$build" != "$key" ] && [ "$build" != "$cache" ]; then break; fi
            if { [ ! -s "$QUEUE/claim-$other" ] || ! read -r claimant _ < "$QUEUE/claim-$other" || ! kill -0 "$claimant" 2>/dev/null; } &&
                lockf -ks -t 0 "$file" true &&
                { [ ! -f "$file.running" ] || lockf -ks -t 0 "$file.running" true; }; then break; fi
            kill -0 "$PPID" 2>/dev/null || exit 143
            sleep 1
        done
    done
    echo "$PPID $pool $target $build" > "$QUEUE/writer-1.$$" && mv -f "$QUEUE/writer-1.$$" "$QUEUE/writer-1"
}

# Keep six GiB in reserve above the 35 GiB floor for concurrent output.
compile_space() {
    disk=$(df -Pk "$HOME" 2>/dev/null | awk 'END {print $4}')
    [ "${disk:-0}" -ge $((41*1024*1024)) ]
}

# Executed by TURN under the same guard as the original single-slot lane.
# Each new waiter names both outputs. A missing record is an older writer.
rust_pick() {
    free=$1 ticket=$2 now=$3
    [ -n "$free" ] || return 0
    busy_keys=" "
    legacy=
    reason=
    if ! compile_space; then
        reason="disk below 41 GiB"
        [ "$free" = 123 ] || return 0
        free=1
    fi
    if [ "$1" != 123 ]; then
        [ -z "$(box_hold "$PWD")" ] || return 0
        for n in 1 2 3; do
            case "$free" in *"$n"*) continue ;; esac
            reason="earlier build"
            [ -s "writer-$n" ] || return 0
            read -r pid pool target build < "writer-$n" || return 0
            [ "$pool" != exclusive ] && kill -0 "$pid" 2>/dev/null || return 0
            busy_keys="$busy_keys$target $build "
            reason=
        done
    fi
    for entry in [01]-*; do
        [ -f "$entry" ] || continue
        if [ ! -s "outputs-$entry" ]; then
            # An old ticket cannot take either extra slot. Its place on
            # slot one stays intact, with the final check at handoff.
            reason="older ticket"
            case "$free" in *1*) return 0 ;; esac
            old_compile_waiter "$entry" || return 0
            legacy=1
            continue
        fi
        read -r pool target build since < "outputs-$entry" || return 0
        if [ -n "$legacy" ] && [ "$pool" != shared ]; then return 0; fi
        if [ "$pool" = exclusive ]; then
            reason="exclusive ticket"
            if [ "$entry" = "$ticket" ] && [ "$1" = 123 ]; then echo 1; fi
            return 0
        fi
        options=$free
        reason="target busy"
        case "$busy_keys" in *" $target "*|*" $build "*) options= ;; esac
        if [ "$pool" = shared ] && [ -n "$options" ]; then
            # Only the caller knows which caches exist in its HOME. Re-read
            # affinity after waiting, since a previous request could have moved it.
            preferred=
            reason="warm cache busy"
            if [ -f affinity ] && [ "${disk:-0}" -ge $((41*1024*1024)) ]; then preferred=$(awk -v k="$target" '$1==k {print $2}' affinity); fi
            case "$preferred" in
                1|2|3) case "$options" in *"$preferred"*) options=$preferred ;; *) options= ;; esac ;;
            esac
        fi
        if [ -z "$options" ]; then
            # A blocked folder may be passed, but after two minutes drain
            # earlier writers instead of continuously admitting more work.
            [ "$entry" != "$ticket" ] && [ "$((now - since))" -lt 120 ] || return 0
            continue
        fi
        [ "$entry" = "$ticket" ] || [ "$ticket" = status ] || return 0
        reason="cache not seeded"
        for n in 1 2 3; do
            case "$options" in *"$n"*) ;; *) continue ;; esac
            if [ "$pool" = shared ] && [ "$n" != 1 ]; then
                [ -f "$HOME/.kuvo-code-build/heavy-rust-box-$n/.seeded" ] || continue
            fi
            reason=
            echo "$n"
            return 0
        done
        # A pruned cache loses its affinity.
        case "$free" in *1*) echo 1 ;; esac
        return 0
    done
}

# Seed only registry dependencies, once, while the original cache has a
# single owner. Never clone another checkout's binaries or incremental data.
rust_cache() {
    base=$HOME/.kuvo-code-build
    if [ "$1" = 1 ]; then
        src=$HOME/.kuvo-code/build/rust-box
        [ -d "$src/debug/deps" ] || return 0
        for i in 2 3; do
            dest=$base/heavy-rust-box-$i
            [ ! -e "$dest" ] || continue
            [ "$(df -Pk "$src" | awk 'END {print $4}')" -ge $((46*1024*1024)) ] || break
            mkdir -p "$base" || break
            seed=$(mktemp -d "$base/.seed-box.XXXXXXXX") || break
            if /usr/bin/rsync -a --exclude='kuvo*' --exclude='libkuvo*' --exclude='incremental/' --exclude='.cargo*-lock' \
                    --exclude='examples/' --include='debug/deps/*.*' --exclude='debug/deps/*' "$src/" "$seed/"; then
                touch "$seed/.seeded" && mv "$seed" "$dest"
            else
                rm -rf -- "$seed"
                break
            fi
        done
    else
        extra_cache="$base/heavy-rust-box-$1"
        export CARGO_BUILD_BUILD_DIR="$extra_cache"
        export RUSTC_WORKSPACE_WRAPPER="${2%/*}/rustc-worktree.sh"
        export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
        export CARGO_PROFILE_DEV_STRIP="${CARGO_PROFILE_DEV_STRIP:-none}"
        export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
        export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
    fi
}

if [ "${1:-}" = --rust-pick ]; then
    shift
    rust_pick "$@"
    exit 0
fi

# TURN asks this copy under the guard, only when it could give the first ticket an extra
# slot. The wait for the guard itself can outlast a change in load or the start of a build.
if [ "${1:-}" = --box-hold ]; then
    box_hold "$DIR/kuvo-code-heavy-box-$uid.queue"
    exit 0
fi

# Use the same decision as the scheduler to explain idle slots. No
# ticket or claim is made. The queue can move while status reads it.
compile_hold() {
    compile_space || { echo "disk below 41 GiB"; return; }
    [ -d "$queue" ] || return 0
    cd "$queue" || return 0
    available=
    for i in 1 2 3; do
        slot_lock "$i"
        [ ! -f "claim-$i" ] || continue
        [ ! -f "$lock" ] || lockf -ks -t 0 "$lock" true || continue
        [ ! -f "$lock.running" ] || lockf -ks -t 0 "$lock.running" true || continue
        available=$available$i
    done
    reason=
    rust_pick "$available" status "$(date +%s)" >/dev/null
    echo "$reason"
}

# Each lane's health (`status`): for each slot, who holds it, since when and whether its command
# runs, and the line's length and its longest wait. It only reads: locks, queue folders, processes.
status() {
    for lane in mac mac-build box rust rust-box observe pc lokum; do
        lane_slots "$lane"
        queue="$prefix-$uid.queue"
        line="$lane:"
        hold=
        [ "$lane" != box ] && [ "$lane" != rust-box ] || hold=$(box_hold "$queue")
        if [ "$lane" = rust-box ] && [ -z "$hold" ]; then hold=$(compile_hold); fi
        for n in $numbers; do
            slot_lock "$n"
            slot_said=
            if [ -f "$lock" ]; then describe_slot "$lock" "$n" "$queue"; fi
            if { [ "$n" -gt 2 ] || { [ "$lane" = rust-box ] && [ "$n" = 2 ]; }; } && [ -z "$slot_said" ] && [ -n "$hold" ]; then
                slot_said="held back ($hold)"
            fi
            line="$line slot $n ${slot_said:-free};"
        done
        waiting=0
        oldest=
        for entry in "$queue"/[01]-*; do
            [ -f "$entry" ] || continue
            waiting=$((waiting + 1))
            at=$(stat -f %B "$entry" 2>/dev/null || stat -c %W "$entry" 2>/dev/null || echo 0)
            if [ "$at" -gt 0 ] && { [ -z "$oldest" ] || [ "$at" -lt "$oldest" ]; }; then oldest=$at; fi
        done
        if [ "$waiting" -gt 0 ]; then
            line="$line $waiting waiting${oldest:+, the longest for $(ago $(($(date +%s) - oldest)))}"
        else
            line="$line none waiting"
        fi
        echo "$line"
    done
}
if [ "${1:-}" = status ] && [ $# -eq 1 ]; then
    status
    exit 0
fi

[ $# -ge 2 ] || usage
holds=
if [ "$1" = --holds ]; then
    holds=1
    shift
fi
kind=$1
shift
case "$kind" in mac | mac-build | box | rust | rust-box | observe | pc | lokum) ;; *) usage ;; esac
cargo_lane=
case "$kind" in rust | rust-box) cargo_lane=1 ;; esac
# The lanes that run their work on another computer: no wait for this Mac, no low priority, not a
# Cargo lane, and no old single lock (they never had older callers).
remote_lane=
case "$kind" in pc | lokum) remote_lane=1 ;; esac
if [ -n "$remote_lane" ] && [ -z "$holds" ]; then
    case "$(basename "$1")" in
        cargo | cargo-locked.sh) echo "Cargo never runs under the $kind lane: it runs on another computer." >&2; exit 64 ;;
    esac
fi

# Preserve argv boundaries for ordinary commands; inspect shell -c scripts as words, ignoring
# quoted arguments. This is a guard against accidental nesting, not a shell interpreter.
if { [ "$kind" = box ] || [ "$kind" = observe ]; } && [ -z "$holds" ]; then
    box_cargo() {
        shell_script=
        skip_pattern=
        for arg do
            if [ -n "$skip_pattern" ]; then skip_pattern=; continue; fi
            if [ -n "$shell_script" ]; then
                printf '%s\n' "$arg" | awk '
                    {
                        while (match($0, /("[^"]*"|\047[^\047]*\047|[^[:space:];&|()"\047])+/)) {
                            word=substr($0, RSTART, RLENGTH)
                            $0=substr($0, RSTART+RLENGTH)
                            gsub(/["\047]/, "", word)
                            if (skip) { skip=0; continue }
                            if (word == "--test-name-pattern") { skip=1; continue }
                            if (word ~ /^--test-name-pattern=/) continue
                            if (word ~ /^([^[:space:]]*\/)?(cargo|cargo-box\.sh|cargo-locked\.sh|cargo-worktree\.sh)$/) found=1
                        }
                    }
                    END { exit !found }
                ' && return 0
                shell_script=
                continue
            fi
            case "$arg" in
                --test-name-pattern) skip_pattern=1 ;;
                --test-name-pattern=*) ;;
                -c | -lc | -cl) shell_script=1 ;;
                cargo | */cargo | cargo-box.sh | */cargo-box.sh | cargo-locked.sh | */cargo-locked.sh | cargo-worktree.sh | */cargo-worktree.sh) return 0 ;;
            esac
        done
        return 1
    }
    if [ "$kind" = observe ]; then
        case " $* " in *" --test "*) echo "heavy.sh: run tests with heavy.sh box. Use observe only for passive measurements." >&2; exit 64 ;; esac
    fi
    if box_cargo "$@"; then
        echo "heavy.sh: the $kind lane doesn't run Cargo; run scripts/cargo-box.sh (or cargo-locked.sh) directly, it queues on its own lane." >&2
        exit 64
    fi
fi

lane_slots "$kind"
SLOTS=1
[ "$numbers" = 1 ] || [ "$kind" = rust-box ] || SLOTS=2
OLD="$DIR/kuvo-code-heavy-$uid.lock"
MAX_LOAD="${KUVO_HEAVY_LOAD:-}"
WAITS="${KUVO_HEAVY_WAIT:-1}"
case "$kind" in mac) DEFAULT_LIMIT=45m ;; mac-build | rust | rust-box | observe) DEFAULT_LIMIT=90m ;; box) DEFAULT_LIMIT=40m ;; pc) DEFAULT_LIMIT=60m ;; lokum) DEFAULT_LIMIT=30m ;; esac

# Jobs run at normal priority (user 12-01: at the lowest priority they got only leftovers on a busy
# Mini and took 2–3 times longer). KUVO_HEAVY_LOW=1 puts a job at low priority again (a prefix:
# `$LOW "$@"`; its children keep it). macOS: utility QoS at nice 20. Linux: nice and ionice.
LOW=
case "${KUVO_HEAVY_LOW:-0}${remote_lane:+remote}$(uname -s 2>/dev/null)" in
    0*) ;;
    *remote*) ;;
    *Darwin)
        if command -v taskpolicy >/dev/null 2>&1; then LOW="taskpolicy -c utility nice -n 20"; else LOW="nice -n 15"; fi
        ;;
    *)
        # (ionice can be refused, in a container: then nice alone.)
        if command -v ionice >/dev/null 2>&1 && ionice -c3 true >/dev/null 2>&1; then LOW="nice -n 15 ionice -c3"; else LOW="nice -n 15"; fi
        ;;
esac

# Whether `ps` answers. A sandbox can refuse it (Auto mode), and then no process can be asked what
# it runs under.
can_ps() { [ -n "$(ps -o command= -p $$ 2>/dev/null)" ]; }

# Match all the slots on one walk up the process tree. $2, when supplied, is the
# particular lock being handed off, for which only an exact match counts.
matches_lane() {
    if [ -n "$2" ]; then
        case "$1" in *" $2 "*) return 0 ;; *) return 1 ;; esac
    fi
    for n in $numbers; do
        slot_lock "$n"
        case "$1" in *" $lock "*) slot_env "$n"; return 0 ;; esac
    done
    if [ -z "$cargo_lane" ] && [ -z "$remote_lane" ]; then
        case "$1" in *" $OLD "*) return 0 ;; esac
    fi
    NESTED=1
    return 1
}

# A wrapper may have cleared inherited claims. Without ps, trust a claim only while
# its process still runs and the lock is held.
holds_any() {
    if can_ps; then
        pid=$$
        while [ "${pid:-1}" -gt 1 ]; do
            cmd=$(ps -o command= -p "$pid" 2>/dev/null) || break
            case "$cmd" in
                "lockf "*" $DIR/kuvo-code-heavy-"*".lock "*) matches_lane "$cmd" "${1:-}" && return 0 ;;
            esac
            pid=$(ps -o ppid= -p "$pid" 2>/dev/null | tr -d ' ')
        done
        return 1
    fi
    for claim in ${KUVO_HEAVY_HELD:-}; do
        case "$claim" in "$DIR"/kuvo-code-heavy-*.lock:*) ;; *) continue ;; esac
        kill -0 "${claim##*:}" 2>/dev/null || continue
        lockf -ks -t 0 "${claim%:*}" true && continue
        matches_lane " ${claim%:*} " "${1:-}" && return 0
    done
    return 1
}

# Whether this process is the one a job's `lockf` just started for its turn on lock $1 (below):
# `ps` says so from the lock above it; without it, the job named its own process, which is lockf's
# parent now.
just_taken() {
    if can_ps; then
        holds_any "$1"
    else
        [ "${KUVO_HEAVY_HOLDING:-}" = "$1:$PPID" ] && ! lockf -ks -t 0 "$1" true
    fi
}

# Read the slot from the lock, including for jobs nested in the same lane.
slot_env() {
    case "$kind" in
        box) unset KUVO_HEAVY_BUILD_SUFFIX ;;
        mac-build) export KUVO_HEAVY_BUILD_SUFFIX="-$1" ;;
        *) return ;;
    esac
    export KUVO_HEAVY_SLOT="$1"
}

# Not waiting (KUVO_HEAVY_WAIT=0): says what for, and stops.
cannot_wait() {
    if [ -n "${NESTED:-}" ]; then
        echo "heavy.sh: this job already holds another lane. Run the $kind command separately. $1" >&2
        exit 75
    fi
    echo "$1" >&2
    exit 75
}

if [ -n "$holds" ]; then
    holds_any
    exit
fi

# The Xcode lanes' jobs build with Xcode's compilation cache, one for every checkout
# (scripts/xcode-cache.sh and its xcconfig, beside this copy: XCODE_XCCONFIG_FILE, unless the caller
# has one), so a build in a new worktree replays what another worktree's build compiled instead of
# compiling it all again. Not the box's: it runs no xcodebuild.
case "$kind" in
    mac | mac-build)
        if [ -f "$(dirname "$0")/xcode-cache.sh" ] && . "$(dirname "$0")/xcode-cache.sh"; then xcode_cache "$(dirname "$0")"; fi
        ;;
esac

# A time like 90m, 600s or 2h (plain: minutes), in seconds; $2 names the variable it came from.
# (Its number in base 10, whatever zeros lead it, and at most six digits.)
seconds_of() {
    case "$1" in
        *[!0-9smh]* | "" | [smh]* | *[smh]?*) ;;
        *)
            number=${1%[smh]}
            while [ "${number#0}" != "$number" ] && [ "${#number}" -gt 1 ]; do number=${number#0}; done
            if [ "${#number}" -le 6 ]; then
                case "$1" in *s) echo "$number" ;; *h) echo $((number * 3600)) ;; *) echo $((number * 60)) ;; esac
                return
            fi
            ;;
    esac
    echo "$2 is a time like 90m, 600s or 2h, or 0 for none (it's $1)." >&2
    exit 64
}
GIVEN_LIMIT="${KUVO_HEAVY_LIMIT:-$DEFAULT_LIMIT}"
LIMIT=$(seconds_of "$GIVEN_LIMIT" KUVO_HEAVY_LIMIT) || exit 64
# How long a slot's holder may hold it without running its command before those in line say so.
STUCK_AFTER="${KUVO_HEAVY_STUCK_AFTER:-120}"
# Memory a new job waits for (below), if asked: the share of it available, in percent (unset: none,
# only swapping and critical pressure count; 0: it doesn't wait for memory at all).
MIN_FREE="${KUVO_HEAVY_MEMORY:-}"
case "$MIN_FREE" in
    "") ;;
    *[!0-9]* | ????*) MIN_FREE=bad ;;
esac
if [ "$MIN_FREE" = bad ] || [ "${MIN_FREE:-0}" -gt 100 ]; then
    echo "KUVO_HEAVY_MEMORY is a share of memory in percent, 0 to 100 (it's ${KUVO_HEAVY_MEMORY:-})." >&2
    exit 64
fi
# Swapping, in MB a second, that counts as short of memory too.
SWAP_MB="${KUVO_HEAVY_SWAP:-10}"
case "$SWAP_MB" in "" | *[!0-9]* | ???????*) echo "KUVO_HEAVY_SWAP is MB a second (it's $SWAP_MB)." >&2; exit 64 ;; esac
MEMORY_SHORT="$DIR/kuvo-code-heavy-memory-short-$(id -u)"
GIVEN_MEMORY_WAIT="${KUVO_HEAVY_MEMORY_WAIT_FOR:-2m}"
MEMORY_WAIT_FOR=$(seconds_of "$GIVEN_MEMORY_WAIT" KUVO_HEAVY_MEMORY_WAIT_FOR) || exit 64
# A job's place in its lane's queue: high goes before normal (0 sorts before 1).
case "${KUVO_HEAVY_PRIORITY:-normal}" in
    normal) PRIORITY=1 ;;
    high) PRIORITY=0 ;;
    *) echo "KUVO_HEAVY_PRIORITY is high or normal (it's $KUVO_HEAVY_PRIORITY)." >&2; exit 64 ;;
esac

# The lane's queue: a folder of its own.
#   <priority>-<number>-<pid>-<slots>  a job in line: 0 high, 1 normal; its number, in the order
#                     jobs came; its process; the original slots it may take (2: either, 1: slot 1 only).
#                     It holds when the job last looked (also read by older copies).
#   identity-<ticket or claim>  the owner's process start time, when available
#   sequence          the last number given
#   claim-<slot>      the process a slot was just given to and when, until its `lockf` holds it
#   guard             the lock whoever reads or changes the queue holds, for milliseconds
QUEUE="$prefix-$uid.queue"
plan=
# merge-one prioritizes its ordinary box and desktop checks. They keep
# their place ahead of normal tickets, without reserving release memory.
# Unknown high-priority wrappers may still launch a linker.
build_mode=ordinary
case "${KUVO_RELEASE_BUILD:-0}:${RELEASE:-0}: $* " in
    1:*|*:1:*|*" --release "*|*" -r "*|*" --profile=release "*|*" release "*)
        build_mode=release
        [ "$kind" != rust-box ] || PRIORITY=0 ;;
esac
if [ "$PRIORITY" = 0 ] && [ "$build_mode" = ordinary ]; then
    case "$1:${2-}:${3-}" in
        */cargo-worktree.sh:rust-box:check|*/cargo-worktree.sh:rust:check|cargo:check:*|*/cargo:check:*) ;;
        *) build_mode=release ;;
    esac
fi
case "$0" in /*) helper=$0 ;; *) helper=$PWD/$0 ;; esac
# Whose turn it is, run under the guard ($1 the queue, $2 and $3 the lock prefix and uid, $4 this job's
# entry or "new", $5 its priority, $6 its pid, $7 the slots it may take, $8 0 when it doesn't wait,
# $9 the physical slots, ${10} this copy of heavy.sh).
# A slot given to this living job (its last look was cut short) is its own still; a
# new job gets its entry (or finds the one it had, as it was). A job's look keeps its place; one
# that's gone (or whose pid now belongs to another process) leaves the line. A slow look must
# not let newer jobs overtake a living waiter. A process is gone only when there is no such process: a
# sandbox may refuse to signal one that runs. A slot is free when its lock isn't held and no one has
# a live claim on it. The free slots go to the
# jobs in line in order, each to the first that may take it; a job that may take either takes slot
# 1, or slot 2 when both are free and one that may take only slot 1 waits behind it. Prints "slot
# <n>" when one is this job's (its claim written, its entry gone), else "wait <entry>" (with the
# count ahead and oldest ticket age on joining), or, told not
# to wait, "busy" (no slot it may take is free) or "ahead" (one is, for a job in line before it).
# shellcheck disable=SC2016 # (its own script: it expands its own arguments)
TURN='
queue=$1 prefix=$2 uid=$3 ticket=$4 priority=$5 me=$6 slots=$7 waits=$8 numbers=$9 helper=${10}
export LC_ALL=C
cd "$queue" || exit 1
now=$(date +%s)
gone() {
    ! kill -0 "$1" 2>/dev/null && case "$(kill -0 "$1" 2>&1)" in *"No such process"*) true ;; *) false ;; esac
}
# A reused PID is not the original waiter. A sandbox may deny ps, in which
# case conservatively keep the ticket until the process is gone.
start_of() { ps -o lstart= -p "$1" 2>/dev/null | sed "s/^ *//;s/ *$//"; }
number() {
    num=$1
    case "$num" in "" | *[!0-9]*) num=0 ;; esac
    while [ "${num#0}" != "$num" ]; do num=${num#0}; done
    num=${num:-0}
}
# COMPAT(2027-03-11): Read old queue entries until no old heavy.sh can run or leave queued jobs.
# Legacy entries have no identity; retain their old expiry rule. For new
# ones check process identity, not the heartbeat, to decide whether to skip a job.
stale_identity() {
    started=$(cat "identity-$1" 2>/dev/null)
    if [ -z "$started" ]; then
        [ "$((now - $2))" -gt 30 ]
        return
    fi
    process=$(ps -o stat= -o lstart= -p "$3" 2>/dev/null | sed "s/^ *//")
    # A killed process may still exist as a zombie until its parent reaps it.
    case "$process" in Z*) return 0 ;; esac
    current=$(printf "%s\n" "$process" | sed "s/^[^ ]* *//;s/ *$//")
    [ -n "$started" ] && [ -n "$current" ] && [ "$started" != "$current" ]
}
for n in $numbers; do
    owner=
    since=
    read -r owner since 2>/dev/null < "claim-$n" || true
    [ "$owner" = "$me" ] || continue
    number "$since"
    if [ "$num" -gt 0 ] && ! stale_identity "claim-$n" "$num" "$me"; then
        for entry in [01]-*; do
            rest=${entry#?-}
            owner=${rest#*-}
            [ "${owner%-*}" != "$me" ] || rm -f "$entry" "identity-$entry"
        done
        echo "slot $n"
        exit 0
    fi
    rm -f "claim-$n" "identity-claim-$n"
done
last=0
[ ! -f sequence ] || read -r last < sequence || true
number "$last"
last=$num
for entry in [01]-*; do
    rest=${entry#?-}
    owner=${rest#*-}
    owner=${owner%-*}
    seen=
    read -r seen 2>/dev/null < "$entry" || true
    number "$seen"
    seen=$num
    if gone "$owner" || [ "$seen" = 0 ] || stale_identity "$entry" "$seen" "$owner"; then
        rm -f "$entry" "identity-$entry"
    elif [ "$ticket" = new ] && [ "$owner" = "$me" ] && [ "${entry%%-*}" = "$priority" ] && [ "${entry##*-}" = "$slots" ]; then
        ticket=$entry
    fi
    number "${rest%%-*}"
    [ "$num" -le "$last" ] || last=$num
done
if [ "$ticket" = new ]; then
    last=$((last + 1))
    echo "$last" > "sequence.$me" && mv -f "sequence.$me" sequence
    ticket=$(printf "%s-%012d-%s-%s" "$priority" "$last" "$me" "$slots")
fi
# Keep the old ticket contents readable by already-running copies of heavy.sh.
# Clean up sidecars left by cancelled jobs or older queue readers.
for identity in identity-[01]-*; do
    [ -f "$identity" ] || continue
    [ -f "${identity#identity-}" ] || rm -f "$identity"
done
[ -f "identity-$ticket" ] || start_of "$me" > "identity-$ticket"
echo "$now" > "$ticket"
case "$prefix" in
    */kuvo-code-heavy-rust-box)
        for file in outputs-[01]-*; do
            [ ! -f "$file" ] || [ -f "${file#outputs-}" ] || rm -f "$file"
        done
        [ -s "outputs-$ticket" ] || echo "${11:-exclusive - -} $now" > "outputs-$ticket"
        ;;
esac
free=
extra=
occupied=0
for n in $numbers; do
    if [ "$n" = 1 ]; then lock="$prefix-$uid.lock"; else lock="$prefix-$n-$uid.lock"; fi
    occupied=$((occupied + 1))
    owner=
    since=
    read -r owner since 2>/dev/null < "claim-$n" || true
    if [ -n "$owner" ]; then
        number "$since"
        since=$num
        if ! gone "$owner"; then
            stale_identity "claim-$n" "$since" "$owner" || continue
            lockf -ks -t 0 "$lock" true || continue
        fi
    fi
    rm -f "claim-$n" "identity-claim-$n"
    lockf -ks -t 0 "$lock" true || continue
    # The Rust command may still be unwinding after its outer lockf was cancelled.
    [ ! -f "$lock.running" ] || lockf -ks -t 0 "$lock.running" true || continue
    occupied=$((occupied - 1))
    if [ "$n" -le 2 ]; then
        free=$free$n
    elif [ -z "$extra" ]; then
        extra=$n
    fi
done
case "$slots:$free" in 2:?* | 1:*1*) open=1 ;; *) open= ;; esac
case "$prefix" in
*/kuvo-code-heavy-rust-box)
    mine=$(KUVO_HEAVY_CANONICAL= /bin/sh "$helper" --rust-pick "$free$extra" "$ticket" "$now") || exit 1
    if [ -n "$mine" ]; then
        read -r pool target build since < "outputs-$ticket" || exit 1
        echo "$me $pool $target $build" > "writer-$mine" || exit 1
        if [ "$pool" = shared ]; then
            { echo "$target $mine"; if [ -f affinity ]; then grep -v "^$target " affinity | head -255; fi; } > affinity.new && mv -f affinity.new affinity
        fi
    fi
    if [ -n "$mine" ] || [ "$waits" = 0 ]; then rm -f "outputs-$ticket"; fi
    ;;
*)
singles=0
for entry in [01]-*; do
    if [ -f "$entry" ] && [ "${entry##*-}" = 1 ]; then singles=$((singles + 1)); fi
done
mine=
for entry in [01]-*; do
    [ -f "$entry" ] || continue
    # Never promise an extra slot to another ticket: it may be an older copy that
    # can only run on 1 or 2. Only the first waiter can claim one for itself.
    if [ -z "$free" ]; then
        if [ -n "$extra" ]; then
            if [ "$entry" != "$ticket" ]; then
                open=1
            elif hold=$(KUVO_HEAVY_CANONICAL= /bin/sh "$helper" --box-hold) && [ -z "$hold" ]; then
                mine=$extra
            fi
        fi
        break
    fi
    extra=
    take=
    if [ "${entry##*-}" = 2 ]; then
        case "$free" in
            12) if [ "$singles" -gt 0 ]; then take=2; else take=1; fi ;;
            *) take=$free ;;
        esac
    else
        singles=$((singles - 1))
        case "$free" in *1*) take=1 ;; esac
    fi
    [ -n "$take" ] || continue
    case "$take" in 1) free=${free#1} ;; 2) free=${free%2} ;; esac
    if [ "$entry" = "$ticket" ]; then
        mine=$take
        break
    fi
done
    ;;
esac
if [ -n "$mine" ]; then
    start_of "$me" > "identity-claim-$mine"
    echo "$me $now" > "claim-$mine"
    rm -f "$ticket" "identity-$ticket"
    echo "slot $mine"
elif [ "$waits" = 0 ]; then
    rm -f "$ticket" "identity-$ticket"
    if [ -n "$open" ]; then echo ahead; else echo busy; fi
elif [ "$4" = new ]; then
    # Snapshot once under the guard, in the same priority and FIFO order as assignment.
    # Count occupied slots before assignment so a free slot promised to an earlier
    # ticket does not count twice. Ticket birth times survive heartbeat writes.
    ahead=$occupied
    oldest=
    for entry in [01]-*; do
        [ "$entry" != "$ticket" ] || break
        [ -f "$entry" ] || continue
        ahead=$((ahead + 1))
        at=$(stat -f %B "$entry" 2>/dev/null) || at=$(stat -c %W "$entry" 2>/dev/null || echo 0)
        number "$at"
        if [ "$num" -gt 0 ] && [ "$num" -le "$now" ] && { [ -z "$oldest" ] || [ "$num" -lt "$oldest" ]; }; then
            oldest=$num
        fi
    done
    echo "wait $ticket $ahead ${oldest:+$((now - oldest))}"
else
    echo "wait $ticket"
fi
'

# The Mac busy: wait until it isn't.
load() { sysctl -n vm.loadavg | awk '{ print $2 }'; }
busy() { [ -n "$MAX_LOAD" ] && [ "$(load | awk -v max="$MAX_LOAD" '{ print ($1 > max) }')" = 1 ]; }

# Short of memory: with builds and the engine going, the Mac ran
# out of memory long before CPU (15 of 16 GB used, 9 GB swapped, the CPU half idle), and the load
# grew with the swapping. So a new job (not one started inside a job already running) also waits
# while the Mac thrashes, by what the system does and says: it's swapping (pages in and out, more
# than $SWAP_MB MB a second since the last look, from vm_stat) or its memory pressure is critical
# (kern.memorystatus_vm_pressure_level), and, when KUVO_HEAVY_MEMORY asks, while less than
# $MIN_FREE% of it is available (kern.memorystatus_level, what `memory_pressure -Q` calls free; with
# 16 GB and a dozen sessions it's below 20% all day, so it isn't asked unless set). Not swap used:
# it stays long after the pressure is gone. Short, it waits until two looks in a row find it isn't,
# so the jobs that waited don't all start at once, and for $MEMORY_WAIT_FOR at most from when any
# job found it short ($MEMORY_SHORT): then the load alone decides (when it's asked to).
memory_level() { sysctl -n kern.memorystatus_vm_pressure_level 2>/dev/null || echo 1; }
memory_free() { sysctl -n kern.memorystatus_level 2>/dev/null || echo 100; }
page_size=$(vm_stat 2>/dev/null | sed -n 's/.*page size of \([0-9]*\) bytes.*/\1/p')
page_size=${page_size:-16384}
# Pages swapped in and out so far.
swapped() { vm_stat 2>/dev/null | awk '/^Swapins/ { gsub("\\.", "", $2); n += $2 } /^Swapouts/ { gsub("\\.", "", $2); n += $2 } END { print n + 0 }'; }
swap_pages=
swap_at=
swap_rate=0
# Looks again: how much it swapped a second since the last look (the first, over three seconds).
look_at_memory() {
    # A busy compile queue already samples swap every second. Reuse a
    # recent baseline for a quick Cargo freshness check, never a cached
    # verdict. Still measure the current counters and pressure ourselves.
    if [ "$kind" = rust-box ] && [ -z "$swap_pages" ] && [ -s "$QUEUE/sample" ]; then
        while read -r prior count; do
            case "$prior$count" in ""|*[!0-9]*) continue ;; esac
            age=$(($(date +%s) - prior))
            [ "$age" -ge 1 ] || continue
            # If counters are unchanged there was no swap even over a
            # longer gap. A change needs a recent baseline for the rate.
            if [ "$age" -le 5 ] || [ "$(swapped)" = "$count" ]; then
                swap_pages=$count
                swap_at=$prior
            fi
            break
        done < "$QUEUE/sample"
    fi
    if [ -z "$swap_pages" ]; then
        swap_pages=$(swapped)
        swap_at=$(date +%s)
        sleep 3
    fi
    pages=$(swapped)
    at=$(date +%s)
    seconds=$((at - swap_at))
    [ "$seconds" -gt 0 ] || seconds=1
    baseline_at=$swap_at baseline_pages=$swap_pages
    swap_rate=$(((pages - swap_pages) * page_size / 1000000 / seconds))
    swap_pages=$pages
    swap_at=$at
    if [ "$kind" = rust-box ] && [ -d "$QUEUE" ]; then
        # Retain one earlier reading for arrivals in this same second.
        printf '%s %s\n%s %s\n' "$at" "$pages" "$baseline_at" "$baseline_pages" > "$QUEUE/sample.$$" &&
            mv -f "$QUEUE/sample.$$" "$QUEUE/sample"
    fi
}
memory_short() {
    [ "$swap_rate" -gt "$SWAP_MB" ] || [ "$(memory_level)" -ge 4 ] || { [ -n "$MIN_FREE" ] && [ "$(memory_free)" -lt "$MIN_FREE" ]; }
}
memory_said() {
    case "$(memory_level)" in 1) pressure=normal ;; 2) pressure=warn ;; 4) pressure=critical ;; *) pressure="level $(memory_level)" ;; esac
    echo "swapping ${swap_rate} MB a second, pressure $pressure, $(memory_free)% available"
}
# How long memory has been short, for any job: since the first that found it so.
short_for() {
    since=
    [ -f "$MEMORY_SHORT" ] && read -r since < "$MEMORY_SHORT" 2>/dev/null
    if [ -z "${since:-}" ]; then
        since=$(date +%s)
        printf '%s\n' "$since" > "$MEMORY_SHORT.$$" && mv -f "$MEMORY_SHORT.$$" "$MEMORY_SHORT"
    fi
    echo $(($(date +%s) - since))
}
# Why it waits now, if it does (in `why`): memory, or the load.
was_short=
calm=0
decide() {
    why=
    if [ "${MIN_FREE:-1}" -gt 0 ] && [ -z "${NESTED:-}" ]; then
        look_at_memory
        if memory_short; then
            calm=0
            was_short=1
            [ "$(short_for)" -lt "$MEMORY_WAIT_FOR" ] && why=memory && return
        elif [ -n "$was_short" ] && [ "$calm" -lt 1 ]; then
            # (Once more, so it's not a moment's calm.)
            calm=$((calm + 1))
            why=memory
            return
        else
            rm -f "$MEMORY_SHORT"
        fi
    fi
    if busy; then why=load; fi
}

# Waits until there's room for a new job: called before it queues for its lane, never while it
# holds a lane's lock, so a job waiting here holds up no one behind it in its lane.
wait_for_room() {
    said=
    decide
    while [ -n "$why" ]; do
        if [ "$why" = memory ]; then
            [ "$WAITS" = 0 ] && cannot_wait "The Mac is short of memory ($(memory_said))."
            [ "$said" = memory ] || echo "Waiting for memory: the Mac is short of it ($(memory_said)), for $GIVEN_MEMORY_WAIT at most…" >&2
        else
            [ "$WAITS" = 0 ] && cannot_wait "The Mac is busy (load $(load), over $MAX_LOAD)."
            [ "$said" = load ] || echo "Waiting while the Mac is busy (load $(load), over $MAX_LOAD)…" >&2
        fi
        said=$why
        sleep 15
        decide
    done
}


# Keep the same locks, queue and tickets as running jobs. A nested command must
# never wait for another lane, even if two jobs ask in opposite order.
NESTED=

# The lock whose turn this process has just taken (below), if any.
TAKEN=
for n in $numbers; do
    slot_lock "$n"
    case "${KUVO_HEAVY_HOLDING:-}" in "$lock" | "$lock":*) ;; *) continue ;; esac
    if just_taken "$lock"; then
        TAKEN=$lock
        break
    fi
done

# A worker whose lockf died during handoff must not queue itself as a new job.
if [ -n "${KUVO_HEAVY_HOLDING:-}" ] && [ -z "$TAKEN" ]; then
    exit 143
fi

if [ -n "$TAKEN" ]; then
    # Its turn, just taken (below). Its claim on the slot is over: the slot's lock holds it now.
    # (Nothing else claims a slot whose lock is held, so this reads and removes it safely.)
    claim="$QUEUE/claim-$n"
    owner=
    since=
    if read -r owner since 2>/dev/null < "$claim" && [ "$owner" = "$PPID" ]; then
        rm -f "$claim" "$QUEUE/identity-${claim##*/}"
    fi
    unset KUVO_HEAVY_HOLDING
    if [ -n "$cargo_lane" ]; then
        # The outer lockf exits immediately on cancellation. This worker and
        # its watchdog keep a second lock until Cargo's process group is cleaned up.
        exec 8>"$TAKEN.running"
        if [ "$WAITS" = 0 ]; then lockf -t 0 8; else lockf 8; fi
    fi
    # What runs under this turn knows it holds the lock, for when `ps` can't say.
    KUVO_HEAVY_HELD="${KUVO_HEAVY_HELD:-} $TAKEN:$PPID"
    slot_env "$n"
    # It says it holds the slot (status reads it), and, once it runs, since when its command does.
    holder_file="$QUEUE/holder-$n"
    mode=$build_mode
    taken_at=$(date +%s)
    say_holder() {
        { printf '%s %s %s %s %s\n%s\n' "$$" "$PPID" "$taken_at" "$1" "$PWD" "$mode" > "$holder_file.$$" && mv -f "$holder_file.$$" "$holder_file"; } 2>/dev/null || true
    }
    say_holder 0
    extra_cache=
    if [ "$kind" = rust-box ] && [ "$n" = 1 ] &&
        { [ ! -s "$QUEUE/writer-1" ] || ! read -r writer _ < "$QUEUE/writer-1" || [ "$writer" != "$PPID" ]; }; then
        old_compile_handoff "$@"
    fi
    if [ "$kind" = rust-box ] && [ -s "$QUEUE/writer-$n" ] &&
        read -r writer pool _ < "$QUEUE/writer-$n" && [ "$writer" = "$PPID" ] && [ "$pool" = shared ]; then
        rust_cache "$n" "$1"
    fi
    # COMPAT(2027-03-11): Coordinate the former common build lock until no old checkout uses it.
    # While jobs were still started the old way, under one lock for every kind (older checkouts'
    # test-app.sh), one of these waited for them, and held that lock too as it ran.
    if [ -z "$cargo_lane" ] && [ -z "$remote_lane" ] && [ "$(date +%Y%m%d)" -le "${KUVO_HEAVY_OLD_UNTIL:-20261026}" ]; then
        if ! lockf -ks -t 0 "$OLD" true; then
            [ "$WAITS" = 0 ] && cannot_wait "A heavy job started the old way is running."
            echo "Waiting for a heavy job started the old way to finish…" >&2
        fi
        old_way=1
        KUVO_HEAVY_HELD="$KUVO_HEAVY_HELD $OLD:$$"
    fi
    export KUVO_HEAVY_HELD
else
    # Inside a job that holds the lock already: on at once.
    if holds_any; then
        exec $LOW "$@"
    fi
    guard_wait=2
    if [ -n "$NESTED" ]; then
        if [ "$kind" = observe ]; then
            echo "heavy.sh: run heavy.sh observe directly, outside other lanes." >&2
            exit 64
        fi
        # Never block on the guard, a slot, or a prior compiler still stopping
        # after cancellation. The worker needs the same rule for its .running lock.
        WAITS=0
        guard_wait=0
        export KUVO_HEAVY_WAIT=0
    fi
    # Says once, for each slot it may take, when the slot's holder hasn't run its command for 2
    # minutes (an older copy waiting for room under the lock, say): a lane held that way stalls.
    stuck_say() {
        for n in $numbers; do
            slot_lock "$n"
            describe_slot "$lock" "$n" "$QUEUE"
            if [ -z "$idle" ]; then
                eval "idle_$n="
                continue
            fi
            since=$(eval echo "\${idle_$n:-}")
            if [ -z "$since" ]; then
                since=$(date +%s)
                # (Its own say gives when it took the slot.)
                [ -z "$idle_from" ] || since=$idle_from
                eval "idle_$n=$since"
            fi
            if [ $(($(date +%s) - since)) -ge "$STUCK_AFTER" ] && [ -z "$(eval echo "\${told_$n:-}")" ]; then
                echo "heavy.sh: slot $n of the $kind lane has been held for $(ago $(($(date +%s) - since))) without its command running: $slot_said." >&2
                eval "told_$n=1"
            fi
        done
    }
    if [ "$kind" = rust-box ]; then
        mkdir -p "$QUEUE" 2>/dev/null || true
        plan=$(rust_plan "$@" 2>/dev/null) || plan=
    fi
    # Room on the Mac first, while it holds nothing (not for a lane whose work runs elsewhere).
    [ -n "$remote_lane" ] || wait_for_room
    # Its kind's turn, through the lane's queue (TURN, above): in line until a slot is its own,
    # then that slot's lock, which it holds as it runs.
    ticket=new
    trap 'rm -f "$QUEUE/$ticket" "$QUEUE/identity-$ticket"; exit 129' HUP
    trap 'rm -f "$QUEUE/$ticket" "$QUEUE/identity-$ticket"; exit 130' INT
    trap 'rm -f "$QUEUE/$ticket" "$QUEUE/identity-$ticket"; exit 143' TERM
    failed=0
    while :; do
        mkdir -p "$QUEUE" 2>/dev/null || true
        if [ "$kind" = box ] || [ "$kind" = rust-box ]; then
            # The original memory check can be minutes old after a wait in line.
            if [ -n "$swap_pages" ] && [ "$ticket" != new ]; then look_at_memory; fi
            # Reading a few old pages back (7-70 per six seconds on the Mini)
            # is normal. Use the same swap rate threshold for both lanes.
            if [ "$swap_rate" -gt "$SWAP_MB" ]; then
                marker=swapping
                [ "$kind" != rust-box ] || marker=swap-rate
                echo "$swap_at" > "$QUEUE/$marker"
            fi
        fi
        # Told not to wait, it waits at most a moment for the guard (lockf exits 75).
        looked=0
        if [ "$WAITS" = 0 ]; then
            turn=$(lockf -k -t "$guard_wait" "$QUEUE/guard" /bin/sh -c "$TURN" sh "$QUEUE" "$prefix" "$uid" "$ticket" "$PRIORITY" "$$" "$SLOTS" 0 "$numbers" "$helper" "$plan") || looked=$?
        else
            turn=$(lockf -k "$QUEUE/guard" /bin/sh -c "$TURN" sh "$QUEUE" "$prefix" "$uid" "$ticket" "$PRIORITY" "$$" "$SLOTS" 1 "$numbers" "$helper" "$plan") || looked=$?
        fi
        case "$turn" in
            "slot "*)
                slot_lock "${turn#slot }"
                slot=$lock
                # Its claim keeps every other queued job off the slot until this `lockf` holds it.
                # COMPAT(2027-03-11): Keep old plain lockf callers serialized until no supported checkout uses them.
                # Only a caller outside the queue (an older script's plain `lockf`) can take it
                # meanwhile: then this one waits for it, or, told not to wait, exits 75.
                if [ "$WAITS" = 0 ]; then
                    KUVO_HEAVY_HOLDING="$slot:$$" exec lockf -k -t 0 "$slot" /bin/sh "$0" "$kind" "$@"
                fi
                KUVO_HEAVY_HOLDING="$slot:$$" exec lockf -k "$slot" /bin/sh "$0" "$kind" "$@"
                ;;
            "wait "*)
                if [ "$ticket" = new ]; then
                    read -r _ ticket ahead age <<EOF
$turn
EOF
                    case "$kind" in
                        rust-box) reason="the box compile slot" ;;
                        *) reason="another $kind job to finish" ;;
                    esac
                    echo "Waiting for $reason. $ahead ahead${age:+, longest wait $(ago "$age")}. This command will start automatically. No need to check." >&2
                fi
                ;;
            busy)
                [ "$kind" != box ] || cannot_wait "All available box slots are busy."
                [ "$SLOTS" = 2 ] && cannot_wait "Another $kind job is running in each of its two slots."
                cannot_wait "Another $kind job is running."
                ;;
            ahead) cannot_wait "Another $kind job is waiting for its turn ahead of this one." ;;
            *)
                [ "$WAITS" = 0 ] && [ "$looked" = 75 ] && cannot_wait "Another $kind job is taking its turn (its queue is busy)."
                [ "$WAITS" = 0 ] && cannot_wait "heavy.sh can't read the $kind queue ($QUEUE)."
                failed=$((failed + 1))
                [ "$failed" != 10 ] || echo "heavy.sh: can't read the $kind queue ($QUEUE); still trying…" >&2
                ;;
        esac
        [ "$turn" = "" ] || failed=0
        # Now and then, whether a slot it may take is held by a job whose command doesn't run.
        looks=$((${looks:-0} + 1))
        [ $((looks % 30)) != 1 ] || stuck_say
        sleep 1
    done
fi

# The job runs in a process group of its own, and the group ends with the job: once the command is
# over, or this helper is stopped, everything the command started that stays in its group is
# stopped too, so nothing is left running behind a finished or cancelled job. The group is stopped
# by its id, which is the job's pid: no `ps`, no search by name (a sandbox refuses `ps`, and a name
# matches other people's processes). TERM first, KILL for what's still there after about 3 seconds.
# A shell that gave the job no group of its own has no group by that id, and the kill finds nothing.
group=
watch=
early=
end_group() {
    [ -n "$group" ] && kill -0 -- "-$group" 2>/dev/null || return 0
    kill -s "$1" -- "-$group" 2>/dev/null || true
    tries=0
    while [ "$tries" -lt 30 ] && kill -0 -- "-$group" 2>/dev/null; do
        sleep 0.1
        tries=$((tries + 1))
    done
    ! kill -0 -- "-$group" 2>/dev/null || kill -s KILL -- "-$group" 2>/dev/null || true
}
end_watch() {
    [ -n "$watch" ] || return 0
    { kill -s KILL -- "-$watch" && wait "$watch"; } 2>/dev/null || true
}
stopped() {
    # Stopped before the job has started (between its start and its id being known): once it has.
    if [ -z "$group" ]; then
        early="$1 $2"
        return 0
    fi
    trap '' HUP INT TERM USR1
    end_group "$1"
    end_watch
    exit "$2"
}
# Past its time limit (the watcher, below, says so).
over_time() {
    trap '' HUP INT TERM USR1
    echo "heavy.sh: this $kind job ran past its time limit ($GIVEN_LIMIT) and was stopped: $*" >&2
    echo "heavy.sh: if it wasn't stuck, give it longer with KUVO_HEAVY_LIMIT (like KUVO_HEAVY_LIMIT=90m)." >&2
    end_group TERM
    end_watch
    exit 124
}

# In a terminal the job stays in the terminal's own group: one in a group of its own couldn't read
# the keyboard (a passphrase prompt would stop it), and Ctrl-C reaches the whole group there anyway.
# Supervise Rust jobs even in a terminal so cancelling the wrapper PID stops Cargo and frees its slot.
# (Its command starts now: whoever looks at its slot sees it running.)
[ -z "${holder_file:-}" ] || say_holder "$(date +%s)"
if [ -z "$cargo_lane" ] && { [ -t 0 ] || { true </dev/tty; } 2>/dev/null; }; then
    [ -n "${old_way:-}" ] && exec lockf -k "$OLD" $LOW "$@"
    exec $LOW "$@"
fi

trap 'stopped HUP 129' HUP
trap 'stopped INT 130' INT
trap 'stopped TERM 143' TERM
# (The command as it was given, for what over_time says.)
command_line=$*
trap 'over_time "$command_line"' USR1
# With job control (set -m) both this shell and the child it forks put the child in its group, and
# on a busy Mac the child's try now and then fails though the group is already its own: bash then
# says "child setpgid (N to N): Operation not permitted" on the stderr it forked with, which is the
# job's (#562: a test that expects a quiet job failed under load). The two children are forked with
# stderr going nowhere, and the job gets the real one back (kept as fd 9) as it starts. (`command`,
# so a stderr that's closed doesn't end this shell.) Until `set +m`, below, what this shell says
# goes nowhere too: nothing it runs there says anything.
command exec 9>&2 2>/dev/null || exec 9>/dev/null 2>/dev/null
set -m
if [ -n "$cargo_lane" ]; then
    # A detached child must not inherit the lock and keep the lane indefinitely.
    $LOW "$@" 8>&- 2>&9 9>&- &
elif [ -n "${old_way:-}" ]; then
    lockf -k "$OLD" $LOW "$@" 2>&9 9>&- &
else
    $LOW "$@" 2>&9 9>&- &
fi
group=$!
# `lockf` doesn't pass a signal on to its command, and lets go of the lock as it ends: this helper
# (the job's `lockf` is its parent) being stopped, even killed, would leave the job running. A
# watcher of its own, in a group of its own too, notices when the parent is gone, stops this shell
# if it's still there, and then the job's group itself if nothing else has: this shell may have been
# killed, and a helper above it may have stopped it before it was done.
parent=$PPID
me=$$
# The watcher keeps its time limit too: once it's up, it tells this shell (USR1), only while the
# parent still runs, so never a process that took a pid since.
(
    ticks=$((LIMIT * 5))
    while kill -0 "$parent" 2>/dev/null; do
        if [ "$LIMIT" -gt 0 ] && [ "$ticks" -ge 0 ]; then
            [ "$ticks" -gt 0 ] || kill -s USR1 "$me" 2>/dev/null || true
            ticks=$((ticks - 1))
        fi
        sleep 0.2
    done
    kill -s TERM "$me" 2>/dev/null || true
    waits=0
    while [ "$waits" -lt 100 ] && kill -0 "$me" 2>/dev/null; do
        sleep 0.1
        waits=$((waits + 1))
    done
    end_group TERM
) >/dev/null 2>&1 9>&- &
watch=$!
set +m
exec 2>&9 9>&-
[ -z "$early" ] || stopped ${early}
status=0
wait "$group" || status=$?
# (Over, by itself: the limit no longer counts.)
trap '' USR1
end_group TERM
end_watch
# Retire a whole cache only after Cargo exits, still holding its slot.
# The next owner of slot one will seed a replacement from fresh dependencies.
if [ -n "${extra_cache:-}" ] && [ -f "$extra_cache/.seeded" ]; then
    if [ "$(du -sk "$extra_cache" | awk '{print $1}')" -ge $((5*1024*1024)) ] ||
        [ "$(df -Pk "$extra_cache" | awk 'END {print $4}')" -lt $((41*1024*1024)) ]; then
        rm -rf -- "$extra_cache"
    fi
fi
exit "$status"
