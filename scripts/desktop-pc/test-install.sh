#!/bin/sh
# Exercise the real installer with a disposable home and a stand-in package.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd -P)
mkdir -p "$root/.claude"
work=$(mktemp -d "$root/.claude/linux-install.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT HUP INT TERM
export HOME="$work/home with spaces" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config"
mkdir -p "$HOME/.kuvo-code" "$work/package/box-release"
printf 'history\n' > "$HOME/.kuvo-code/history"
printf '#!/bin/sh\nprintf "%%s\\n" "$@"\n' > "$work/package/kuvo"
printf '#!/bin/sh\nexit 0\n' > "$work/package/box-release/kuvo-install"
printf '{}' > "$work/package/box-release/boxes.json"
cp "$root/mac/AppIcon.icon/Assets/artwork-light.png" "$work/package/kuvo.png"
cp "$root/gpui/scripts/linux/install.sh" "$work/package/install.sh"
chmod +x "$work/package/kuvo" "$work/package/box-release/kuvo-install"
sh "$work/package/install.sh"
test "$("$HOME/.local/bin/kuvo" 'kuvo-code://open?session=ses_1')" = 'kuvo-code://open?session=ses_1'
grep -Fx 'MimeType=x-scheme-handler/kuvo-code;' "$XDG_DATA_HOME/applications/run.kuvo.code.desktop"
grep -Fx "Exec=\"$HOME/.local/share/kuvo/kuvo\" %u" "$XDG_DATA_HOME/applications/run.kuvo.code.desktop"
sh "$work/package/install.sh"
sh "$HOME/.local/share/kuvo/install.sh" --uninstall
test ! -e "$HOME/.local/share/kuvo"
test ! -L "$HOME/.local/bin/kuvo"
test ! -e "$XDG_DATA_HOME/applications/run.kuvo.code.desktop"
test ! -e "$XDG_DATA_HOME/icons/hicolor/512x512/apps/run.kuvo.code.png"
test "$(cat "$HOME/.kuvo-code/history")" = history
printf 'other app\n' > "$HOME/.local/bin/kuvo"
if sh "$work/package/install.sh"; then echo 'Replaced somebody else’s launcher' >&2; exit 1; fi
test "$(cat "$HOME/.local/bin/kuvo")" = 'other app'
# A home whose path needs no quoting gets an Exec without quotes: xdg-open, where no desktop
# opens links itself, takes the quotes for part of the program's name (#5081).
export HOME="$work/plain-home" XDG_DATA_HOME="$work/plain-data"
mkdir -p "$HOME"
sh "$work/package/install.sh"
grep -Fx "Exec=$HOME/.local/share/kuvo/kuvo %u" "$XDG_DATA_HOME/applications/run.kuvo.code.desktop"
if command -v xdg-open >/dev/null 2>&1 && command -v update-desktop-database >/dev/null 2>&1; then
    test "$(env -u XDG_CURRENT_DESKTOP -u DESKTOP_SESSION -u GNOME_DESKTOP_SESSION_ID -u KDE_FULL_SESSION DISPLAY=:9 XDG_DATA_DIRS="$XDG_DATA_HOME" xdg-open 'kuvo-code://open?session=ses_1')" = 'kuvo-code://open?session=ses_1'
fi
sh "$HOME/.local/share/kuvo/install.sh" --uninstall
