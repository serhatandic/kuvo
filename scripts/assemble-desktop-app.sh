#!/bin/sh
# Second part of build-desktop-app.sh. The parent has validated the build,
# copied the binary out of the Cargo folder and taken the mac-build slot.
set -eu
: "${OUT:?}" "${VERSION:?}"
work=$1
test -x "$work/kuvo"
BOX_SIGNING_KEY=$(cat <&3)
exec 3<&-
APP="$OUT/Kuvo.app"
NEW="$APP.new"
trap 'rm -rf "$NEW"' EXIT
# Discard leftovers only when we are ready to assemble this version.
rm -rf "$NEW" "$OUT/Kuvo-$VERSION.zip"

# Kuvo's icon, as Xcode made it in the Mac app: the .icns, and the layered one macOS 26 draws.
mkdir "$work/icon"
xcrun actool mac/AppIcon.icon --compile "$work/icon" --app-icon AppIcon --platform macosx \
    --minimum-deployment-target "$MIN_SYSTEM" --output-partial-info-plist "$work/icon.plist" >"$work/actool" || { cat "$work/actool" >&2; exit 1; }
test -s "$work/icon/AppIcon.icns" || { echo "actool made no AppIcon.icns from mac/AppIcon.icon." >&2; exit 1; }

# Kuvo Helper, for the box's release, and kuvo-keys: each signed ad hoc, as its own.
# (A private feed's build: both signed with its identity, kuvo-keys kept, as the user's copy needs it.)
if [ "$IDENTITY" = "-" ]; then SIGNED_KEYS=""; else SIGNED_KEYS=1; fi
env -u HELPER_EXECUTABLE -u KEYS_EXECUTABLE -u IN_APP_EXECUTABLE KUVO_SIGNED_KEYS="$SIGNED_KEYS" SIGN_IDENTITY="$IDENTITY" APP_ID="$APP_ID" VERSION="$VERSION" BUILD="$BUILD" \
    ICON="$work/icon/AppIcon.icns" ./scripts/build-helper.sh "$work/helper"
# Sparkle, as this checkout pins it.
SPARKLE=$(./scripts/sparkle.sh)

mkdir -p "$NEW/Contents/MacOS" "$NEW/Contents/Resources"
cp "$work/kuvo" "$NEW/Contents/MacOS/kuvo"
strip -rSTx "$NEW/Contents/MacOS/kuvo"
cp "$work/helper/kuvo-keys" "$NEW/Contents/MacOS/kuvo-keys"
# The copy of Kuvo Helper macOS lists (never in Contents/Helpers, where a Kuvo from before looks for
# the box's own).
mkdir -p "$NEW/Contents/Library"
ditto "$work/helper/in-app/Kuvo Helper.app" "$NEW/Contents/Library/Kuvo Helper.app"
cp "$work/icon/AppIcon.icns" "$NEW/Contents/Resources/AppIcon.icns"
[ ! -f "$work/icon/Assets.car" ] || cp "$work/icon/Assets.car" "$NEW/Contents/Resources/Assets.car"
# What the app is made with, and under which terms, as the Mac app carried them.
cp LICENSE NOTICE THIRD_PARTY_LICENSES.txt "$NEW/Contents/Resources/"
cp gpui/LICENSES-DEPS.md "$NEW/Contents/Resources/LICENSES-DEPS.md"

INFO="$NEW/Contents/Info.plist"
cp gpui/kuvo/mac/Info.plist "$INFO"
put() { plutil -insert "$1" "-$2" "$3" "$INFO"; }
put CFBundleIdentifier string "$APP_ID"
put CFBundleShortVersionString string "$VERSION"
put CFBundleVersion string "$BUILD"
put LSMinimumSystemVersion string "$MIN_SYSTEM"
put CFBundleIconFile string AppIcon
[ ! -f "$NEW/Contents/Resources/Assets.car" ] || put CFBundleIconName string AppIcon
# Its updates, as 0.7's release's, where a feed is named: checked once a day from the start (no
# question first), and an update checked against the key before it's unpacked.
if [ -n "$FEED_URL" ]; then
    put SUFeedURL string "$FEED_URL"
    [ -z "$CURRENT_FEED_URL" ] || put KuvoCurrentFeedURL string "$CURRENT_FEED_URL"
    put SUPublicEDKey string "$UPDATE_PUBLIC_KEY"
    put SUEnableAutomaticChecks bool true
    put SUVerifyUpdateBeforeExtraction bool true
    # (And its Mac's own Kuvo updates it: a build that names no feed, one to try, is never replaced.)
    put KuvoUpdates bool true
fi
plutil -lint "$INFO" >/dev/null

# Sparkle, trimmed to what the app uses, as 0.7's was: Apple silicon only, no XPC services (only
# sandboxed apps need them), no headers, English only. (Signed again below, inside out.)
mkdir -p "$NEW/Contents/Frameworks"
ditto "$SPARKLE/Sparkle.framework" "$NEW/Contents/Frameworks/Sparkle.framework"
(
    cd "$NEW/Contents/Frameworks/Sparkle.framework"
    rm -rf XPCServices Headers PrivateHeaders Modules \
        Versions/B/XPCServices Versions/B/Headers Versions/B/PrivateHeaders Versions/B/Modules
    find Versions/B/Resources -name '*.lproj' ! -name 'Base.lproj' ! -name 'en.lproj' -exec rm -rf {} +
    for binary in Versions/B/Sparkle Versions/B/Autoupdate Versions/B/Updater.app/Contents/MacOS/Updater; do
        if lipo "$binary" -verify_arch x86_64 2>/dev/null; then
            lipo "$binary" -thin arm64 -output "$binary.arm64" && mv "$binary.arm64" "$binary"
        fi
    done
)

# The box's release, from this checkout's own sources, with the helper in its pack. Signed with
# the box releases' key where it's given; else with one made here and gone with this build.
PACKS="$work/packs"
if [ "${PRIVATE_FEED:-}" = 1 ]; then PACKS="$OUT/feed-packs"; fi
mkdir "$PACKS"
RELEASE_DIR="$NEW/Contents/Resources/box-release"
if [ -z "$BOX_SIGNING_KEY" ]; then
    BOX_SIGNING_KEY=$("$NODE" -e 'process.stdout.write(require("node:crypto").generateKeyPairSync("ed25519").privateKey.export({ type: "pkcs8", format: "pem" }))')
    echo "No KUVO_BOX_SIGNING_KEY: the box's release is signed with a key made for this build, which no box trusts for an update."
fi
mkdir "$RELEASE_DIR"
# One native release from staged programs, with all six target packs and
# the stored signed bridge. The primary archive is the Apple silicon target.
set --
for target in $RUST_TARGETS; do
    made="${MADE_PACKS:-}/$target/box-$VERSION-$target.tar.gz"
    if [ -n "${MADE_PACKS:-}" ] && [ -s "$made" ]; then cp "$made" "$PACKS/"; continue; fi
    case "$target" in *-windows-*) program=kuvo-box.exe ;; *) program=kuvo-box ;; esac
    case "$target" in *-apple-darwin) bundle="$work/helper/Kuvo Helper.app" ;; *) bundle="" ;; esac
    NODE="$NODE" ./scripts/box-release.sh --rust-pack "$target" \
        "$RUST_PROGRAMS/rust-program-$target/$program" "$VERSION" "$work/rust-$target" ${bundle:+"$bundle"}
    cp "$work/rust-$target/box-$VERSION-$target.tar.gz" "$PACKS/"
    if [ "$target" = aarch64-apple-darwin ]; then
        cp "$work/rust-$target/kuvo-install-bin" "$work/rust-$target/kuvo-install" "$RELEASE_DIR/"
        cp "$PACKS/box-$VERSION-$target.tar.gz" "$PACKS/box-$VERSION.tar.gz"
    fi
done
if [ -n "${TYPESCRIPT_BRIDGE:-}" ]; then
    # COMPAT(2027-03-11): Sign the bridge alongside native packs until all supported updates use native packs.
    python3 scripts/release-modes.py "$TYPESCRIPT_BRIDGE"/box-*.tar.gz
    set -- "$@" --bridge "$TYPESCRIPT_BRIDGE/boxes.json"
fi
printf '%s' "$BOX_SIGNING_KEY" | "$NODE" scripts/sign-box.mjs --key-stdin "$VERSION" "$PACKS/box-$VERSION.tar.gz" "$BOX_URL" \
    --rust-packs "$@" >"$work/boxes.json"
mv "$work/boxes.json" "$RELEASE_DIR/boxes.json"
if [ -n "${TYPESCRIPT_BRIDGE:-}" ]; then
    # COMPAT(2027-03-11): Serve the bridge to returning computers from the feed.
    bridge=$("$NODE" -e 'const signed = JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8"));
        process.stdout.write(new URL(JSON.parse(Buffer.from(signed.manifest, "base64")).pack.url).pathname.split("/").pop())' "$TYPESCRIPT_BRIDGE/boxes.json")
    cp -p "$TYPESCRIPT_BRIDGE/$bridge" "$PACKS/"
fi
# Local setup reads the target filename. SSH installs fetch other targets from the signed feed.
cp "$PACKS/box-$VERSION-aarch64-apple-darwin.tar.gz" "$RELEASE_DIR/"

# Signed inside out: Sparkle's programs and the framework, kuvo-keys (as Kuvo itself to the
# Keychain), the copy of Kuvo Helper, and the app over all of it.
KUVO_SIGNED_KEYS="$SIGNED_KEYS" SIGN_IDENTITY="$IDENTITY" ./scripts/sign-desktop-app.sh "$NEW"

# Checked before it takes the last build's place: one that doesn't pass is never left there.
PRIVATE_FEED="${PRIVATE_FEED:-}" ./scripts/check-desktop-app.sh "$NEW"
rm -rf "$APP"
mv "$NEW" "$APP"
if [ "${ZIP:-}" = 1 ]; then
    ditto -c -k --keepParent "$APP" "$OUT/Kuvo-$VERSION.zip"
    python3 scripts/release-modes.py "$OUT/Kuvo-$VERSION.zip"
    echo "Packed $OUT/Kuvo-$VERSION.zip"
fi
if [ "$IDENTITY" = "-" ]; then SIGNED_SAY="signed ad hoc"; else SIGNED_SAY="signed with $IDENTITY"; fi
echo "Built $APP $VERSION ($APP_ID, $SIGNED_SAY, $(du -sh "$APP" | cut -f1 | tr -d " "))"
if [ "$APP_ID" = run.kuvo.code ]; then
    echo "It's Kuvo itself: opened, it sets up or moves into the real ~/.kuvo-code. Never open it on a Mac in use."
fi
