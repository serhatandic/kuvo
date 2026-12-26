#!/bin/sh
# Runs a Cargo command, and ends a compiler or lint it starts that takes far more processor time or
# memory than one crate needs, naming the crate (12-26: a lint on one crate never ended, and took
# all of a computer's memory). macOS and Linux.
#
#   scripts/compile-limit.sh cargo clippy -p kuvo_setup --lib
#
#   KUVO_COMPILE_MINUTES   processor time for one crate (15 unless set; 0 for none). Not the time that
#                          passes: a busy computer makes a sound build wait.
#   KUVO_COMPILE_GB        memory for one crate (10 unless set; 0 for none)
#
# Optimized builds and CI have no limit here: their time and memory are of another size, and their
# own.
set -eu
minutes=${KUVO_COMPILE_MINUTES:-15}
gigabytes=${KUVO_COMPILE_GB:-10}
for limit in "$minutes" "$gigabytes"; do
    case "$limit" in "" | *[!0-9.]* | *.*.* | .)
        echo "KUVO_COMPILE_MINUTES and KUVO_COMPILE_GB are numbers, 0 for none (one is $limit)." >&2
        exit 64 ;;
    esac
done
[ -z "${CI:-}" ] || exec "$@"
for arg do
    case "$arg" in
        --) break ;;
        bench | install | --release | -r | --profile | --profile=*) exec "$@" ;;
    esac
done

# The compilers under process $1, as "pid crate seconds kilobytes lint-or-compile": those it
# started, and those a compile cache's server runs for them (the same crate, build and folder).
compilers() {
    ps -axww -o pid= -o ppid= -o time= -o rss= -o args= 2>/dev/null | awk -v root="$1" '
        function seconds(time,    parts, n, i, days, total) {
            days = 0
            if (split(time, parts, "-") == 2) { days = parts[1]; time = parts[2] }
            n = split(time, parts, ":")
            total = 0
            for (i = 1; i <= n; i++) total = total * 60 + parts[i]
            return days * 86400 + total
        }
        {
            parent[$1] = $2
            crate = build = folder = ""
            lint = "compile"
            for (i = 5; i <= NF; i++) {
                if ($i == "--crate-name") crate = $(i + 1)
                else if ($i ~ /^extra-filename=/) build = $i
                else if ($i == "--out-dir") folder = $(i + 1)
                else if ($i ~ /clippy-driver$/) lint = "lint"
            }
            if (crate == "" || crate == "___") next
            what[$1] = crate SUBSEP build SUBSEP folder
            said[$1] = crate " " int(seconds($3)) " " $4 " " lint
        }
        END {
            for (pid in what) {
                up = pid
                for (steps = 0; steps < 64 && up > 1 && up != root; steps++) up = parent[up]
                if (up == root) { ours[pid] = 1; asked[what[pid]] = 1 }
            }
            for (pid in what) if ((pid in ours) || (what[pid] in asked)) print pid, said[pid]
        }'
}

# What process $1 holds in kilobytes, also what the system compressed or swapped out ($2: what
# `ps` counts, which is neither).
memory() {
    if [ -r "/proc/$1/status" ]; then
        awk '/^Vm(RSS|Swap):/ { n += $2 } END { print n + 0 }' "/proc/$1/status" 2>/dev/null
    else
        top -l 1 -pid "$1" -stats mem 2>/dev/null | awk -v counted="$2" '
            { last = $1 }
            END {
                unit = 0
                if (last ~ /^[0-9.]+K/) unit = 1
                else if (last ~ /^[0-9.]+M/) unit = 1024
                else if (last ~ /^[0-9.]+G/) unit = 1048576
                n = last * unit
                print int(n > counted ? n : counted)
            }'
    fi
}

command=$$
watch() {
    looks=0
    while sleep 1; do
        # (One that ended stays, as a zombie, until its caller has read what this still holds open.)
        case "$(ps -o stat= -p "$command" 2>/dev/null)" in "" | Z*) return 0 ;; esac
        looks=$((looks + 1))
        [ $((looks % 5)) = 0 ] || continue
        compilers "$command" | while read -r pid crate seconds counted kind; do
            # (One just begun is under any limit: only the others are asked more closely.)
            held=$counted
            [ "$seconds" -lt 20 ] || held=$(memory "$pid" "$counted")
            why=$(awk -v s="$seconds" -v kb="${held:-0}" -v m="$minutes" -v gb="$gigabytes" 'BEGIN {
                if (gb > 0 && kb > gb * 1048576) printf "%.1f GB of memory, over the limit of %s GB", kb / 1048576, gb
                else if (m > 0 && s > m * 60) printf "%d min %d s of processor time, over the limit of %s min", s / 60, s % 60, m
            }')
            [ -n "$why" ] || continue
            echo "compile-limit.sh: ended the $kind of the crate $crate: it took $why for one crate." >&2
            echo "compile-limit.sh: something in $crate makes the $kind run away. If it needs that much, set KUVO_COMPILE_GB or KUVO_COMPILE_MINUTES." >&2
            kill -s TERM "$pid" 2>/dev/null || true
            sleep 2
            kill -s KILL "$pid" 2>/dev/null || true
        done
    done
}
# The command takes this process's place, so its signals, terminal and answer are its own.
watch </dev/null >/dev/null &
exec "$@"
