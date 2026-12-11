#!/bin/sh
# List compatibility paths, oldest review date first (undated paths first of all).
# COMPAT(YYYY-MM-DD): what it supports and the condition under which it can go.
# Historical COMPAT(version item) tags keep their tag and add [review YYYY-MM-DD].
# A marker names the old path, not the surrounding current code.
# A date is a deadline to review removal, not permission to discard old saved data.
# Optionally filter by a historical version, as before.
set -eu
cd "$(dirname "$0")/.."

want=${1:-}
case "$want" in
  "" | 0.7 | beta.1 | beta.30 | layout.4) ;;
  *) echo "Usage: scripts/compat.sh [0.7 | beta.1 | beta.30 | layout.4]" >&2; exit 2 ;;
esac

today=$(date -u +%Y-%m-%d)
# git grep respects ignore rules (no build outputs), and includes new source files.
matches=$(git --no-optional-locks grep --untracked -n -I -E 'COMPAT[[:space:]]*[( :]' -- \
  box gpui mac/helper/Sources scripts \
  ':(exclude)scripts/compat.sh' ':(exclude)scripts/test_compat_markers.mjs' \
  ':(exclude)scripts/test_compat_scan.mjs') || {
  status=$?
  [ "$status" -eq 1 ] || exit "$status"
}
printf '%s\n' "$matches" |
  awk -v want="$want" -v today="$today" '
    FILENAME != "-" { if ($0 !~ /^#/ && NF == 3) kinds[$1 " " $2] = $3; next }
    /^[^:]+\.(rs|swift|js|mjs|sh|py|ps1):[0-9]+:|^box\/resources\/(keeper|install)\/[^\/.:]+:[0-9]+:/ {
      split($0, at, ":")
      where = at[1] ":" at[2]
      marker = substr($0, index($0, "COMPAT"))
      if (want != "" && index(marker, "COMPAT(" want " ") != 1) next
      # Review dates may be written directly in the tag or after a historical tag.
      date = ""
      if (match(marker, /COMPAT[[:space:]]*\([0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]\)/))
        date = substr(marker, RSTART + RLENGTH - 11, 10)
      if (match(marker, /\[review [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]\]/))
        date = substr(marker, RSTART + 8, 10)
      if (date != "") {
        split(date, d, "-")
        days = d[2] == 2 ? 28 + (d[1] % 4 == 0 && (d[1] % 100 != 0 || d[1] % 400 == 0)) : (d[2] == 4 || d[2] == 6 || d[2] == 9 || d[2] == 11 ? 30 : 31)
        if (d[2] < 1 || d[2] > 12 || d[3] < 1 || d[3] > days) date = ""
      }
      status = date == "" ? "UNDATED" : date <= today ? "PAST DUE" : "DATED"
      # Keep the historical tag retention rules visible even when frozen
      # resource comments still describe their original release deadline.
      if (match(marker, /COMPAT\([^)]*\)/)) {
        tag = substr(marker, RSTART + 7, RLENGTH - 8)
        kind = kinds[tag]
        if (kind == "stays") marker = marker " (retained until the user retires support for Macs before 1.0)"
        else if (kind == "next") marker = marker " (pending the compatibility retirement pass)"
        else if (kind == "feed") marker = marker " (retained until a release with boxes.json is newest)"
      }
      print (date == "" ? "0000-00-00" : date) "\t" status "\t" where "\t" marker
    }' protocol/compat-kinds.txt - |
  LC_ALL=C sort |
  awk -F '\t' '
    { counts[$2]++; printf "%-8s %s  %s  %s\n", $2, ($1 == "0000-00-00" ? "----------" : $1), $3, $4 }
    END { printf "\n%d past due, %d undated, %d dated\n", counts["PAST DUE"], counts["UNDATED"], counts["DATED"] }'
