#!/bin/sh
# Install the extracted Linux release for the current user; never install as root.
set -eu
[ "$(id -u)" != 0 ] || { echo 'Run this as your desktop user, not root.' >&2; exit 1; }
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
app="$HOME/.local/share/kuvo"
launcher="$HOME/.local/bin/kuvo"
desktop="$data/applications/run.kuvo.code.desktop"
icon="$data/icons/hicolor/512x512/apps/run.kuvo.code.png"
refresh() {
    if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$data/applications" ]; then
        update-desktop-database "$data/applications"
    fi
}
owned() { [ -f "$app/.kuvo-desktop-install" ] && [ ! -L "$app" ]; }
case "${1:-}" in
    --uninstall)
        [ "$#" = 1 ] || exit 2
        if owned; then
            if [ -L "$launcher" ] && [ "$(readlink "$launcher")" = "$app/kuvo" ]; then rm -- "$launcher"; fi
            rm -f -- "$desktop" "$icon"
            rm -rf -- "$app"
            refresh
        fi
        exit 0 ;;
    '') [ "$#" = 0 ] || exit 2 ;;
    *) echo 'Usage: install.sh [--uninstall]' >&2; exit 2 ;;
esac
[ -x "$source_dir/kuvo" ] && [ -f "$source_dir/kuvo.png" ] && [ -f "$source_dir/box-release/boxes.json" ] && [ -x "$source_dir/box-release/kuvo-install" ] || {
    echo 'Run install.sh from an extracted Kuvo release.' >&2; exit 1;
}
if [ -e "$app" ] || [ -L "$app" ]; then
    owned || { echo "Not replacing an existing folder: $app" >&2; exit 1; }
fi
if [ -e "$launcher" ] || [ -L "$launcher" ]; then
    [ -L "$launcher" ] && [ "$(readlink "$launcher")" = "$app/kuvo" ] || { echo "Not replacing $launcher" >&2; exit 1; }
fi
mkdir -p "$HOME/.local/share" "$HOME/.local/bin" "$data/applications" "$(dirname "$icon")"
# Build beside the final folder, so a failed copy leaves the existing app intact.
if [ "$source_dir" != "$app" ]; then
    stage=$(mktemp -d "$HOME/.local/share/.kuvo-install.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT HUP INT TERM
    cp -R -- "$source_dir/." "$stage/"
    touch "$stage/.kuvo-desktop-install"
    if owned; then mv -- "$app" "$stage.old"; fi
    if ! mv -- "$stage" "$app"; then
        [ ! -d "$stage.old" ] || mv -- "$stage.old" "$app"
        exit 1
    fi
    rm -rf -- "$stage.old"
    trap - EXIT HUP INT TERM
fi
ln -sfn -- "$app/kuvo" "$launcher"
install -m 644 "$app/kuvo.png" "$icon"
# Exec is quoted according to the Desktop Entry specification (including literal percent signs),
# where the path needs it: xdg-open, where no desktop opens links itself, reads quotes as part of
# the program's name.
case "$app/kuvo" in
    *[!A-Za-z0-9_./+-]*) exec_path="\"$(printf '%s' "$app/kuvo" | sed 's/\\/\\\\\\\\/g; s/["`$]/\\\\&/g; s/%/%%/g')\"" ;;
    *) exec_path="$app/kuvo" ;;
esac
cat > "$desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Kuvo
Exec=$exec_path %u
Icon=run.kuvo.code
Terminal=false
Categories=Development;
MimeType=x-scheme-handler/kuvo-code;
DESKTOP
refresh
printf 'Installed Kuvo at %s\n' "$app"
