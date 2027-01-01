#!/bin/bash
# Run on a release folder after sign-apps. Exercise the actual installer media
# check on both layouts without using a signing identity or changing the build.
set -euo pipefail
cd "$(dirname "$0")/.."
release=${1:?Give the absolute path to a signed release folder}
work=$(mktemp -d "${TMPDIR:-/tmp}/kuvo-release-mac.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
# Exercise the same read-only disk image check as assembly. Load the release
# functions through status, with the mount point in this test's scratch folder.
(
    BUILD_HOME="$work"
    source scripts/release.sh status "$(plutil -extract version raw -o - "$release/meta.json")" >/dev/null
    COMMIT=$(json "$release/meta.json" commit)
    APP_ID=$(json "$release/meta.json" appId)
    if [[ $(json "$release/meta.json" test) == true ]]; then TEST=1; fi
    mkdir -p "$R/tmp" "$R/signed/carried"
    cp "$release/signed/carried/boxes.json" "$R/signed/carried/"
    check_dmg "$release/signed/mac/Kuvo.dmg"
)
app="$work/Kuvo.app"
ditto "$release/signed/mac-work/Kuvo.app" "$app"
media="$app/Contents/Resources/box-release"
cmp "$media/boxes.json" "$release/signed/carried/boxes.json"
scripts/check-desktop-app.sh "$app"
version=$(plutil -extract version raw -o - "$release/meta.json")

# Reproduce the rejected bundle. Its outer signature holds even with this
# extra archive, so the media check itself must stop it before submission.
cp "$media/box-$version-aarch64-apple-darwin.tar.gz" "$media/box-$version.tar.gz"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
if scripts/check-desktop-app.sh "$app"; then
    echo "Accepted a second pack in the app." >&2
    exit 1
fi
