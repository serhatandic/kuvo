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
    check_dmg "$release/signed/mac/KuvoCode.dmg"
)
app="$work/Kuvo.app"
ditto "$release/signed/mac-work/Kuvo.app" "$app"
media="$app/Contents/Resources/box-release"
cmp "$media/boxes.json" "$release/signed/carried/boxes.json"
bridge=$(node - "$media/boxes.json" "$release/signed/bridge-pack.tar.gz" <<'JS'
const fs = require("node:fs"), crypto = require("node:crypto"), assert = require("node:assert/strict");
const read = envelope => JSON.parse(Buffer.from(envelope.manifest, "base64"));
const outer = JSON.parse(fs.readFileSync(process.argv[2]));
const inner = JSON.parse(read(outer).bridge);
const { pack, version } = read(inner);
const archive = fs.readFileSync(process.argv[3]);
assert.equal(crypto.createHash("sha256").update(archive).digest("hex"), pack.sha256);
assert.equal(archive.length, pack.size);
assert.equal(new URL(pack.url).pathname.split("/").pop(), `box-${version}.tar.gz`);
console.log(`box-${version}.tar.gz`);
JS
)
scripts/check-desktop-app.sh "$app"
test ! -e "$media/$bridge" || { echo "The app contains the legacy archive." >&2; exit 1; }

# Reproduce the rejected bundle. Its outer signature holds even with this
# extra archive, so the media check itself must stop it before submission.
cp "$release/signed/bridge-pack.tar.gz" "$media/$bridge"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
if scripts/check-desktop-app.sh "$app"; then
    echo "Accepted a second pack in the app." >&2
    exit 1
fi
