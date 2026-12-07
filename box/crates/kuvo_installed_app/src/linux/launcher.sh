#!/bin/sh
# Opens Kuvo: the version `current` names, or the one before it where that one isn't there. It's the
# one path the desktop knows, and decides nothing else, so it rarely changes
# (docs/architecture/linux-app.md).
app=$(dirname -- "$(readlink -f -- "$0")")
for which in current previous; do
    version=
    [ -f "$app/$which" ] && IFS= read -r version <"$app/$which"
    case "$version" in
        *[!A-Za-z0-9._-]* | *..*) continue ;;
        v_[0-9]*) ;;
        *) continue ;;
    esac
    # (`.old`: a repair of this version was cut short between its two renames.)
    for folder in "$version" "$version.old"; do
        [ -x "$app/versions/$folder/kuvo" ] && exec "$app/versions/$folder/kuvo" "$@"
    done
done
said='Some of Kuvo’s files are missing. Install it again: curl -fsSL https://kuvo.run/install.sh | sh'
printf '%s\n' "$said" >&2
[ -t 2 ] || ! command -v notify-send >/dev/null 2>&1 || notify-send Kuvo "$said"
exit 1
