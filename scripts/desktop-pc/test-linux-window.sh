#!/bin/bash
# Smoke the installed app on a Linux display, in an already prepared, disposable home.
# The screenshot is only the window belonging to the process we start, not the desktop.
set -euo pipefail
[[ $# == 1 || $# == 2 ]] || { echo 'Usage: test-linux-window.sh installed-app [screenshot.png]' >&2; exit 2; }
[[ $(uname -s) == Linux && -n "${DISPLAY:-}" ]]
account_home=$(getent passwd "$(id -un)" | cut -d: -f6)
[[ -n "$account_home" && -d "$HOME" && $(realpath "$HOME") != "$(realpath "$account_home")" ]] || {
    echo 'Use a disposable desktop home, not your account home.' >&2; exit 2;
}
app=$(realpath "$1")
[[ "$app" == "$(realpath "$HOME")/.local/share/kuvo/kuvo" ]] || { echo 'Install the app in the disposable home first.' >&2; exit 2; }
log="$HOME/.kuvo-code/desktop/window-test.log"
mkdir -p "$(dirname "$log")"
"$app" > "$log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
window=
deadline=$((SECONDS + 60))
while (( SECONDS < deadline )); do
    kill -0 "$pid" 2>/dev/null || { cat "$log"; echo 'Kuvo exited before opening its window.' >&2; exit 1; }
    while read -r candidate; do
        if xprop -id "$candidate" _NET_WM_PID 2>/dev/null | grep -Eq "= $pid$"; then
            # A mapped window with a real size, not a clipboard or graphics helper window.
            info=$(xwininfo -id "$candidate" 2>/dev/null) || continue
            if [[ "$info" == *'Map State: IsViewable'* ]] && [[ "$info" =~ Width:\ ([0-9]+) ]] && (( BASH_REMATCH[1] > 300 )); then window=$candidate; break; fi
        fi
    done < <(xwininfo -root -tree | awk '$1 ~ /^0x[0-9a-fA-F]+$/ {print $1}')
    [[ -z "$window" ]] || break
    sleep .1
done
[[ -n "$window" ]] || { cat "$log"; echo 'Kuvo never opened a visible window on this display.' >&2; exit 1; }
printf 'Kuvo opened a mapped X11 window (pid %s).\n' "$pid"
# Some display servers expose a window but only their compositor can capture its pixels.
# The mapping check above is independent of whether XGetImage can read a painted frame.
(( $# == 2 )) || exit 0
# The X server mapped the window; give the renderer a bounded wait for actual contents.
frame_deadline=$((SECONDS + 20))
while :; do
    if import -window "$window" "$2" 2> "$log.screenshot" && identify -format '%[fx:standard_deviation]' "$2" | awk '{exit !($1 > 0.005)}'; then break; fi
    (( SECONDS < frame_deadline )) || { cat "$log.screenshot" >&2; echo 'Could not capture a painted frame.' >&2; exit 1; }
    sleep .2
done
printf 'Captured a painted frame.\n'
