#!/bin/sh
# Builds build/Kuvo.dmg from build/Kuvo.app (scripts/build-desktop-app.sh),
# with the app next to a link to Applications for drag-to-install.
#   APP             another desktop app bundle to put in the image
#   DMG             where it goes (default build/Kuvo.dmg)
#   SIGN_IDENTITY   if set to a real identity, the disk image is signed too
#   DMG_SECONDS     how long macOS has to make it, before it's tried once more (default 300)
set -eu
umask 022
cd "$(dirname "$0")/.."

APP="${APP:-build/Kuvo.app}"
DMG="${DMG:-build/Kuvo.dmg}"
if [ ! -d "$APP" ]; then
    echo "Build the app first: scripts/build-desktop-app.sh" >&2
    exit 1
fi

# dmgbuild writes the window layout directly instead of scripting Finder, so it
# also works on headless CI machines. Kept in its own environment under build.
VENV=build/dmgbuild
if [ ! -x "$VENV/bin/dmgbuild" ]; then
    python3 -m venv "$VENV"
    "$VENV/bin/pip" install --quiet --disable-pip-version-check "dmgbuild==1.6.5"
fi

# (It takes well under a minute. dmgbuild's working copy is .temp…, beside the image.)
# shellcheck disable=SC2016 # Expand arguments inside the shell that's run in time.
python3 -I scripts/disk-image-in-time.py "${DMG_SECONDS:-300}" "$DMG" sh -ec '
    rm -f "$3" "$(dirname "$3")"/.temp*"$(basename "$3")"
    exec "$1" -s scripts/dmg-settings.py -D app="$2" Kuvo "$3"
' sh "$VENV/bin/dmgbuild" "$APP" "$DMG"
python3 scripts/release-modes.py "$DMG"

if [ -n "${SIGN_IDENTITY:-}" ] && [ "$SIGN_IDENTITY" != "-" ]; then
    codesign --force --sign "$SIGN_IDENTITY" --timestamp "$DMG"
fi
echo "Built $DMG ($(du -h "$DMG" | cut -f1))"
