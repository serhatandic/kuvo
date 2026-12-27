#!/bin/sh
# Signs a desktop app bundle (scripts/build-desktop-app.sh) inside out: what it carries first, the
# app over them last, so the signature holds for all of it (codesign --verify --deep --strict) and
# notarization takes it. Everything with the hardened runtime, but an ad hoc app itself: under it,
# a process loads only libraries signed by its own team, and ad hoc code has none, so an ad hoc
# app with it can't load its own Sparkle ("mapping process and mapped file (non-platform) have
# different Team IDs"). Signed with a Developer ID, the app and Sparkle are one team's, and the
# app has the hardened runtime as notarization requires. Whatever it's signed with, check it loads
# its Sparkle as the app will: `<Kuvo.app>/Contents/MacOS/kuvo --updater-status` (it starts and
# reaches nothing; 0 where Sparkle loads, with the feed it names).
#   scripts/sign-desktop-app.sh <Kuvo.app>
#   SIGN_IDENTITY     "-" (the default): ad hoc, as every local build is. A Developer ID (its
#                     SHA-1) is the release's step: with a secure
#                     timestamp too, as notarization requires.
#   KUVO_SIGNED_KEYS  1: explicit consent to sign kuvo-keys with a real identity.
#                     Without it a real-identity signing is refused. The private feed opts in.
# In order:
#   Contents/Frameworks/Sparkle.framework   Autoupdate and Updater.app (the programs that install
#                                           an update and show its progress), then the framework
#   Contents/MacOS/kuvo-keys                as the app itself to the Keychain: its identifier, and
#                                           no entitlements
#   Contents/Resources/box-release/kuvo-install-bin   a Rust release's: the program kuvo-install
#                                           hands a Mac's making and moving to
#   Contents/Library/Kuvo Helper.app        the copy of Kuvo Helper macOS lists: Kuvo Helper to
#                                           macOS, so its identifier and entitlements
#   the app                                 as its bundle ID; no entitlements (what macOS asks
#                                           about is asked of Kuvo Helper, signed in the box's
#                                           release, which this never changes)
set -eu
umask 022

if [ $# -ne 1 ] || [ ! -d "$1/Contents" ]; then
    echo "Usage: scripts/sign-desktop-app.sh <Kuvo.app>" >&2
    exit 2
fi
APP=$1
IDENTITY="${SIGN_IDENTITY:--}"
if [ "$IDENTITY" != "-" ] && [ "${KUVO_SIGNED_KEYS:-}" != 1 ]; then
    echo "Signing kuvo-keys with a real identity requires KUVO_SIGNED_KEYS=1." >&2
    exit 2
fi
KEYS="$APP/Contents/MacOS/kuvo-keys"
python3 "$(dirname "$0")/release-modes.py" "$APP"
test -x "$KEYS" || { echo "No kuvo-keys at $KEYS" >&2; exit 1; }
ID=$(plutil -extract CFBundleIdentifier raw -o - "$APP/Contents/Info.plist")
if [ "$IDENTITY" = "-" ]; then
    set -- --force --sign - --options runtime
    APP_RUNTIME=""
else
    set -- --force --sign "$IDENTITY" --options runtime --timestamp
    APP_RUNTIME=runtime
fi

FRAMEWORK="$APP/Contents/Frameworks/Sparkle.framework"
if [ -d "$FRAMEWORK" ]; then
    codesign "$@" "$FRAMEWORK/Versions/B/Autoupdate"
    codesign "$@" "$FRAMEWORK/Versions/B/Updater.app"
    codesign "$@" "$FRAMEWORK"
fi

codesign "$@" --identifier "$ID" "$KEYS"

INSTALLER="$APP/Contents/Resources/box-release/kuvo-install-bin"
if [ -f "$INSTALLER" ]; then
    codesign "$@" "$INSTALLER"
fi

HELPER="$APP/Contents/Library/Kuvo Helper.app"
test -d "$HELPER" || { echo "No Kuvo Helper at $HELPER" >&2; exit 1; }
codesign "$@" --identifier "$ID.box" --entitlements "$(dirname "$0")/../mac/helper/KuvoHelper.entitlements" "$HELPER"

if [ -n "$APP_RUNTIME" ]; then
    codesign "$@" --identifier "$ID" "$APP"
else
    codesign --force --sign - --identifier "$ID" "$APP"
fi
