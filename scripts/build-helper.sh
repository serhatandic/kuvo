#!/bin/sh
# Builds Kuvo Helper (protocol/PROTOCOL.md, "This Mac's box: its helper"), the small program a
# Mac's box runs under in ~/.kuvo-code, and kuvo-keys, the one-time hand-over of Kuvo Code 0.7's
# Keychain items to it, from their own package (mac/helper), on their own: no app is built or
# needed. The helper signed, so it can be notarized as it is and packed into the box's release;
# kuvo-keys is included in every build.
#   scripts/build-helper.sh <folder>      makes <folder>/Kuvo Helper.app, <folder>/kuvo-keys, and
#                      <folder>/in-app/Kuvo Helper.app: the copy Kuvo.app carries, for macOS to list
#                      (docs/architecture/mac-permissions.md)
#   SIGN_IDENTITY      codesigning identity (default "-": ad hoc, for local use); with one, a
#                      secure timestamp too, as notarization requires. The hardened runtime always.
#   APP_ID             the bundle ID (default run.kuvo.code.dev, a build's to try): kuvo-keys is
#                      signed with it, and the helper's ID is it with .box after it. A test's own family
#                      (run.kuvo.code.trial4) never meets a real one in the Keychain or launchd.
#                      Kuvo's own, run.kuvo.code, is only for a release (RELEASE=1, or the private
#                      feed's PRIVATE_FEED=1), and with an identity only for the one every release is
#                      signed with (helper-requirement.sh): macOS keeps what's allowed Kuvo Helper by
#                      its ID and signature, so another with that ID would take its place
#                      (docs/architecture/mac-permissions.md).
#   VERSION, BUILD     the helper's version and build number (default 0.0.0 and 0: a local build)
#   ICON               an .icns for the helper (Kuvo's: what Login Items and macOS's
#                      questions show); none, and it has macOS's plain one
#   KUVO_SIGNED_KEYS   1: explicit consent to sign kuvo-keys with a real identity.
#                      Without it a real-identity build is refused; the private feed opts in.
#                      A signed kuvo-keys can read 0.7's Keychain items without a prompt.
#   HELPER_EXECUTABLE, KEYS_EXECUTABLE, IN_APP_EXECUTABLE   each built already (a test's debug build),
#                      not built here
# The helper's identifier, its signer and its place stay the same from version to version: macOS
# keeps what you allowed it, and its Keychain items, by them. Nothing here installs or runs it.
#
# To notarize what a Developer ID signed (the release's step, never a session's):
#   ditto -c -k --keepParent "<folder>/Kuvo Helper.app" helper.zip
#   xcrun notarytool submit helper.zip --wait …   then   xcrun stapler staple "<folder>/Kuvo Helper.app"
#   (kuvo-keys, a bare program, is notarized inside the app that carries it: it can't be stapled.)
set -eu
umask 022

if [ $# -ne 1 ] || [ -z "$1" ]; then
    echo "Usage: scripts/build-helper.sh <folder>" >&2
    exit 2
fi
if [ "${SIGN_IDENTITY:--}" != "-" ] && [ "${KUVO_SIGNED_KEYS:-}" != 1 ]; then
    echo "Signing kuvo-keys with a real identity requires KUVO_SIGNED_KEYS=1." >&2
    exit 2
fi
mkdir -p "$1"
FOLDER=$(cd "$1" && pwd -P)
cd "$(dirname "$0")/.."
SIGN_IDENTITY="${SIGN_IDENTITY:--}"
APP_ID="${APP_ID:-run.kuvo.code.dev}"
case "$APP_ID" in
    *[!A-Za-z0-9.-]* | "" | .* | *.box) echo "Not Kuvo's bundle ID: $APP_ID" >&2; exit 2 ;;
esac
if [ "$APP_ID" = run.kuvo.code ] && [ "${RELEASE:-}" != 1 ] && [ "${PRIVATE_FEED:-}" != 1 ]; then
    echo "Only a release is built as Kuvo itself ($APP_ID): leave APP_ID out for a build to try." >&2
    exit 2
fi
HELPER_ID="$APP_ID.box"
VERSION="${VERSION:-0.0.0}"
BUILD="${BUILD:-0}"
NAME="Kuvo Helper"
PACKAGE=mac/helper
OUT="$FOLDER/$NAME.app"

built() {
    product=$1
    set -- --arch arm64
    # The machine engine also ships for Intel Macs. The same signed Helper starts both.
    # (Kuvo.app, and what it carries, is for Apple silicon alone.)
    [ "$product" != KuvoHelper ] || set -- "$@" --arch x86_64
    swift build -c release --package-path "$PACKAGE" --product "$product" "$@" -q >&2
    echo "$(swift build -c release --package-path "$PACKAGE" "$@" --show-bin-path)/$product"
}
# (One built elsewhere is a test's: never signed as the real thing, which would give a test build,
# with its test-only options, Kuvo's identity.)
if [ "$SIGN_IDENTITY" != "-" ] && [ -n "${HELPER_EXECUTABLE:-}${KEYS_EXECUTABLE:-}${IN_APP_EXECUTABLE:-}" ]; then
    echo "HELPER_EXECUTABLE, KEYS_EXECUTABLE and IN_APP_EXECUTABLE are for ad hoc builds only: a signed one is built here." >&2
    exit 2
fi
if [ -n "${HELPER_EXECUTABLE:-}" ]; then EXECUTABLE=$HELPER_EXECUTABLE; else EXECUTABLE=$(built KuvoHelper); fi
if [ -z "${HELPER_EXECUTABLE:-}" ]; then
    for arch in arm64 x86_64; do
        minimum=$(xcrun vtool -arch "$arch" -show-build "$EXECUTABLE" | awk '$1 == "minos" {print $2}')
        [ "$minimum" = 13.0 ] || { echo "Kuvo Helper ($arch) must target macOS 13.0, got ${minimum:-no slice}." >&2; exit 1; }
    done
fi
if [ -n "${KEYS_EXECUTABLE:-}" ]; then KEYS_BUILT=$KEYS_EXECUTABLE; else KEYS_BUILT=$(built kuvo-keys); fi
if [ -n "${IN_APP_EXECUTABLE:-}" ]; then IN_APP_BUILT=$IN_APP_EXECUTABLE; else IN_APP_BUILT=$(built KuvoHelperInApp); fi
test -x "$KEYS_BUILT" || { echo "No kuvo-keys at $KEYS_BUILT" >&2; exit 1; }
test -x "$EXECUTABLE" || { echo "No KuvoHelper at $EXECUTABLE" >&2; exit 1; }
test -x "$IN_APP_BUILT" || { echo "No KuvoHelperInApp at $IN_APP_BUILT" >&2; exit 1; }

# Each made beside where it goes, then put in place whole.
NEW="$OUT.new"
NEW_KEYS="$FOLDER/kuvo-keys.new"
IN_APP="$FOLDER/in-app/$NAME.app"
NEW_IN_APP="$IN_APP.new"
# (And never a kuvo-keys left from an earlier build, whatever becomes of this one.)
rm -rf "$NEW" "$NEW_KEYS" "$NEW_IN_APP" "$FOLDER/kuvo-keys"
trap 'rm -rf "$NEW" "$NEW_KEYS" "$NEW_IN_APP"' EXIT
mkdir -p "$NEW/Contents/MacOS" "$NEW/Contents/Resources"
cp "$EXECUTABLE" "$NEW/Contents/MacOS/$NAME"
[ -n "${HELPER_EXECUTABLE:-}" ] || strip -rSTx "$NEW/Contents/MacOS/$NAME"
cp "$KEYS_BUILT" "$NEW_KEYS"
[ -n "${KEYS_EXECUTABLE:-}" ] || strip -rSTx "$NEW_KEYS"
INFO="$NEW/Contents/Info.plist"
# Its names, and what macOS says as it asks, for what the box's agents and integrations reach.
cp "$PACKAGE/Info.plist" "$INFO"
put() { plutil -insert "$1" "-$2" "$3" "$INFO"; }
put CFBundleIdentifier string "$HELPER_ID"
put CFBundleShortVersionString string "$VERSION"
put CFBundleVersion string "$BUILD"
put LSMinimumSystemVersion string 13.0
if [ -n "${ICON:-}" ]; then
    test -f "$ICON" || { echo "No icon at $ICON" >&2; exit 1; }
    cp "$ICON" "$NEW/Contents/Resources/AppIcon.icns"
    put CFBundleIconFile string AppIcon
fi

# The copy Kuvo.app carries: the same names, icon and words, and a program that keeps no box. Its
# build number is no version: macOS lists the copy with the highest, so it stays above every Helper's.
mkdir -p "$FOLDER/in-app"
ditto "$NEW" "$NEW_IN_APP"
cp "$IN_APP_BUILT" "$NEW_IN_APP/Contents/MacOS/$NAME"
[ -n "${IN_APP_EXECUTABLE:-}" ] || strip -rSTx "$NEW_IN_APP/Contents/MacOS/$NAME"
plutil -replace CFBundleVersion -string 1000 "$NEW_IN_APP/Contents/Info.plist"
# (What Kuvo reads of a Helper that keeps a box: this one doesn't.)
for key in KuvoHelperKeepsMachine KuvoHelperRenews; do plutil -remove "$key" "$NEW_IN_APP/Contents/Info.plist"; done

# The services' marks for its menu bar panel's rings: the desktop app's own (gpui/assets/marks),
# one set for both, read by the service's id (`ServiceMark`).
mkdir -p "$NEW/Contents/Resources/Marks"
cp "$PACKAGE/../../gpui/assets/marks/"*.svg "$NEW/Contents/Resources/Marks/"
python3 scripts/release-modes.py "$NEW" "$NEW_IN_APP"

if [ "$SIGN_IDENTITY" = "-" ]; then
    set -- --force --sign - --options runtime
else
    set -- --force --sign "$SIGN_IDENTITY" --options runtime --timestamp
fi
for bundle in "$NEW" "$NEW_IN_APP"; do
    codesign "$@" --identifier "$HELPER_ID" --entitlements "$PACKAGE/KuvoHelper.entitlements" "$bundle"
    codesign --verify --strict --deep "$bundle"
    scripts/check-helper.sh "$bundle"
    if [ "$APP_ID" = run.kuvo.code ] && [ "$SIGN_IDENTITY" != "-" ]; then scripts/helper-requirement.sh "$bundle"; fi
done
# kuvo-keys is Kuvo itself to the Keychain: its identifier, and no entitlements.
codesign "$@" --identifier "$APP_ID" "$NEW_KEYS"
codesign --verify --strict "$NEW_KEYS"

rm -rf "$OUT" "$IN_APP"
mv "$NEW" "$OUT"
mv "$NEW_IN_APP" "$IN_APP"
mv -f "$NEW_KEYS" "$FOLDER/kuvo-keys"
echo "Built $OUT ($HELPER_ID), its copy for Kuvo.app in $FOLDER/in-app, and $FOLDER/kuvo-keys ($APP_ID)"
trap - EXIT
