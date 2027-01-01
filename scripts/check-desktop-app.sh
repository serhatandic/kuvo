#!/bin/sh
# Checks a desktop app bundle scripts/build-desktop-app.sh built, without opening it: that it's
# signed whole, and carries what the app sets a Mac up from, each where the app and the box's
# installer look for it and as they check it.
#   scripts/check-desktop-app.sh <Kuvo.app>
#       Info.plist reads, and names its ID, version and program, and Kuvo's own (run.kuvo.code) has that
#       version written into its program, with its commit (scripts/stamp-programs.py); the signature holds for the
#       bundle and everything in it (codesign --verify --deep --strict); kuvo-keys is there, signed
#       as the app; the box's release is whole: boxes.json's signature is its key's, its version
#       the app's, its pack the one it names (SHA-256), every file in the pack what the pack's
#       box.json says (as `kuvo-install` and the box check it), and Kuvo Helper in it still signed,
#       as <ID>.box, and the copy of it in Contents/Library, the same program to macOS. A Rust release carries the Apple silicon pack boxes.json names, and no other pack.
#       Sparkle, the app's updater, is in Contents/Frameworks, signed, for Apple silicon,
#       and where Info.plist names a feed, its key too (Kuvo's own for run.kuvo.code, never for
#       a copy).
#   scripts/check-desktop-app.sh --run <Kuvo.app>
#       That, then a dry run: a COPY of the bundle with another bundle ID (<ID>.check, signed ad
#       hoc again), in a home folder made for it, is asked what the computer holds
#       (`kuvo --install-status`: the app runs its `kuvo-install status`, and nothing after it).
#       A new home's answer is `fresh`, with `new` to run. Without a root of its own the copy must
#       refuse before any installer runs. The bundle itself is never run, and nothing is read or
#       written in your own home folder: the copy, its home and the engine `status` fetches (it
#       needs the network) are in a temporary folder that goes when this ends.
#   NODE   the Node to read the release with (default: node)
#   PRIVATE_FEED   1: Kuvo itself may read a private feed (https, never the real feed or key):
#          the user's own copy, scripts/private-feed.sh.
set -eu

RUN=0
if [ "${1:-}" = "--run" ]; then RUN=1; shift; fi
if [ $# -ne 1 ] || [ ! -d "$1/Contents" ]; then
    echo "Usage: scripts/check-desktop-app.sh [--run] <Kuvo.app>" >&2
    exit 2
fi
APP=$(cd "$1" && pwd -P)
cd "$(dirname "$0")/.."
NODE="${NODE:-node}"
fail() { echo "check-desktop-app: $1" >&2; exit 1; }

INFO="$APP/Contents/Info.plist"
plutil -lint "$INFO" >/dev/null || fail "its Info.plist doesn't read."
info() { plutil -extract "$1" raw -o - "$INFO" 2>/dev/null; }
ID=$(info CFBundleIdentifier) || fail "its Info.plist names no bundle ID."
VERSION=$(info CFBundleShortVersionString) || fail "its Info.plist names no version."
EXECUTABLE=$(info CFBundleExecutable) || fail "its Info.plist names no program."
test -x "$APP/Contents/MacOS/$EXECUTABLE" || fail "its program ($EXECUTABLE) isn't in it."
icon=$(info CFBundleIconFile) || fail "its Info.plist names no icon."
test -s "$APP/Contents/Resources/$icon.icns" || fail "its icon ($icon.icns) isn't in it."
# Kuvo itself says its version and commit from what was written into its program, not from here.
if [ "$ID" = run.kuvo.code ]; then
    python3 -I scripts/stamp-programs.py check - "$VERSION" "$APP/Contents/MacOS/$EXECUTABLE" || fail "its program isn't stamped as $VERSION."
fi

codesign --verify --deep --strict "$APP" || fail "its signature doesn't hold."
signed() { codesign -d --verbose=2 "$1" 2>&1; }
identifier() { signed "$1" | sed -n 's/^Identifier=//p'; }
[ "$(identifier "$APP")" = "$ID" ] || fail "it's signed as $(identifier "$APP"), not as $ID."
if signed "$APP" | grep -q '^Signature=adhoc$'; then SIGNER="ad hoc"; else SIGNER=$(signed "$APP" | sed -n 's/^Authority=//p' | head -n 1); fi

# kuvo-keys, where the box's move looks for it (<bundle>/Contents/MacOS/kuvo-keys), as the app
# itself to the Keychain.
KEYS="$APP/Contents/MacOS/kuvo-keys"
test -x "$KEYS" || fail "it carries no kuvo-keys (Contents/MacOS/kuvo-keys): the move from Kuvo Code 0.7 couldn't hand over its Keychain items."
codesign --verify --strict "$KEYS" || fail "kuvo-keys's signature doesn't hold."
[ "$(identifier "$KEYS")" = "$ID" ] || fail "kuvo-keys is signed as $(identifier "$KEYS"), not as $ID."

# Sparkle, the app's updater (updates/sparkle.rs loads it from here), and its feed and key.
SPARKLE="$APP/Contents/Frameworks/Sparkle.framework"
test -d "$SPARKLE" || fail "it carries no Sparkle (Contents/Frameworks/Sparkle.framework): it can't update itself."
for part in "$SPARKLE/Versions/B/Autoupdate" "$SPARKLE/Versions/B/Updater.app" "$SPARKLE"; do
    codesign --verify --strict "$part" || fail "Sparkle's ${part#"$SPARKLE"/} isn't signed as it should be."
    signed "$part" | grep -q 'flags=.*runtime' || fail "Sparkle's ${part#"$SPARKLE"/} isn't signed with the hardened runtime."
done
for binary in "$SPARKLE/Versions/B/Sparkle" "$SPARKLE/Versions/B/Autoupdate" "$SPARKLE/Versions/B/Updater.app/Contents/MacOS/Updater"; do
    [ "$(lipo -archs "$binary")" = arm64 ] || fail "Sparkle's ${binary#"$SPARKLE"/} isn't for Apple silicon alone."
done
test ! -e "$SPARKLE/Versions/B/XPCServices" || fail "Sparkle still has its XPC services, which only a sandboxed app uses."
# A feed only where the build named one (a private feed or a test copy's own): then its key
# too, updates checked before they're unpacked, and Kuvo’s release key for the original app, never for a copy.
# (A release's own feed is the newest release's; a beta's, the beta tag's: as the keeper's
# public_feed, box/crates/kuvo_keeper/src/updater.rs.)
# (From 0.8.0 on, the live one beside it too, appcast-current.xml as KuvoCurrentFeedURL, which Sparkle
# reads only once Kuvo on its Mac says it runs 0.8.0: docs/releases.md, "Two feeds".)
STABLE_FEED=$(sed -n 's/^REAL_FEED_URL="\(.*\)"$/\1/p' scripts/build-desktop-app.sh)
BETA_FEED=$(sed -n 's/^REAL_BETA_FEED_URL="\(.*\)"$/\1/p' scripts/build-desktop-app.sh)
CURRENT_FEED=$(sed -n 's/^REAL_CURRENT_FEED_URL="\(.*\)"$/\1/p' scripts/build-desktop-app.sh)
CURRENT_BETA_FEED=$(sed -n 's/^REAL_CURRENT_BETA_FEED_URL="\(.*\)"$/\1/p' scripts/build-desktop-app.sh)
[ -n "$STABLE_FEED" ] && [ -n "$BETA_FEED" ] && [ -n "$CURRENT_FEED" ] && [ -n "$CURRENT_BETA_FEED" ] || fail "Kuvo's own feeds couldn't be read from scripts/build-desktop-app.sh."
case "$VERSION" in *-beta.*) REAL_FEED=$BETA_FEED; REAL_LIVE=$CURRENT_BETA_FEED ;; *) REAL_FEED=$STABLE_FEED; REAL_LIVE=$CURRENT_FEED ;; esac
case "$("$NODE" scripts/release-lanes.mjs lane "$VERSION" 2>/dev/null || echo none)" in
    before) REAL_LIVE="" ;;
    none) REAL_FEED="" REAL_LIVE="" ;;
esac
real_feed() { case "$1" in "$STABLE_FEED"|"$BETA_FEED"|"$CURRENT_FEED"|"$CURRENT_BETA_FEED") return 0 ;; esac; return 1; }
REAL_KEY=$(sed -n 's/^REAL_UPDATE_PUBLIC_KEY="\(.*\)"$/\1/p' scripts/build-desktop-app.sh)
if FEED=$(info SUFeedURL); then
    UPDATE_KEY=$(info SUPublicEDKey) || fail "its Info.plist names a feed but no update key (SUPublicEDKey)."
    [ "$(info SUVerifyUpdateBeforeExtraction)" = true ] || fail "its Info.plist doesn't have updates checked before they're unpacked (SUVerifyUpdateBeforeExtraction)."
    if [ "$ID" = run.kuvo.code ] && [ "${PRIVATE_FEED:-}" = 1 ]; then
        # (The user's own copy reading a private feed, scripts/private-feed.sh: never the real ones.)
        case "$FEED" in https://?*) ;; *) fail "its private feed isn't read over https: $FEED." ;; esac
        ! real_feed "$FEED" && ! real_feed "$(info KuvoCurrentFeedURL || true)" && [ "$UPDATE_KEY" != "$REAL_KEY" ] || fail "a private feed's build reads Kuvo's own feed or key."
    elif [ "$ID" = run.kuvo.code ]; then
        [ "$FEED" = "$REAL_FEED" ] || fail "Kuvo reads $FEED, not its own feed."
        [ "$(info KuvoCurrentFeedURL || true)" = "$REAL_LIVE" ] || fail "Kuvo's live feed isn't ${REAL_LIVE:-none, as before 0.8.0}."
        [ "$UPDATE_KEY" = "$REAL_KEY" ] || fail "Kuvo trusts updates signed with another key than its own."
    elif real_feed "$FEED" || real_feed "$(info KuvoCurrentFeedURL || true)" || [ "$UPDATE_KEY" = "$REAL_KEY" ]; then
        fail "a copy of its own ($ID) reads Kuvo's own feed or trusts its key: it would be offered the real app."
    fi
    FEED_SAY="reading $FEED"
else
    FEED_SAY="with no feed (it doesn't update itself)"
fi
SPARKLE_VERSION=$(plutil -extract CFBundleShortVersionString raw -o - "$SPARKLE/Resources/Info.plist")

# The box's release, where the app looks for it.
RELEASE="$APP/Contents/Resources/box-release"
for name in boxes.json kuvo-install "box-$VERSION-aarch64-apple-darwin.tar.gz"; do
    test -f "$RELEASE/$name" || fail "its release has no $name (Contents/Resources/box-release)."
done
sh -n "$RELEASE/kuvo-install" || fail "its kuvo-install isn't a shell script that reads."
temporary=${TMPDIR:-/tmp}
work=$(mktemp -d "${temporary%/}/kuvo-check-app.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/pack"
tar -xzf "$RELEASE/box-$VERSION-aarch64-apple-darwin.tar.gz" -C "$work/pack" || fail "its release's pack doesn't unpack."
cat >"$work/release.mjs" <<'EOF'
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
const [release, pack, version, rustManifest] = process.argv.slice(2);
const fail = words => { console.error(`check-desktop-app: ${words}`); process.exit(1); };
const sha256 = file => crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
// boxes.json, as a box reads it (PROTOCOL.md, "Updates"): the manifest, signed by the key it names.
const boxes = JSON.parse(fs.readFileSync(path.join(release, "boxes.json"), "utf8"));
const manifestBytes = Buffer.from(boxes.manifest, "base64");
const manifest = JSON.parse(manifestBytes);
const spki = Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), Buffer.from(boxes.key, "base64url")]);
const key = crypto.createPublicKey({ key: spki, format: "der", type: "spki" });
if (!crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifestBytes]), key, Buffer.from(boxes.signature, "base64"))) fail("its release's boxes.json isn't signed by the key it names.");
if (manifest.version !== version) fail(`its release is ${manifest.version}'s, and the app is ${version}.`);
// The pack's own record, as `kuvo-link.js install` checks it before anything is made.
const box = JSON.parse(fs.readFileSync(path.join(pack, "box.json"), "utf8"));
if (box.version !== version || box.engine !== manifest.engine) fail("its release's box.json and boxes.json name different versions.");
for (const [name, sum] of Object.entries(box.files)) {
  if (!fs.lstatSync(path.join(pack, name), { throwIfNoEntry: false })?.isFile() || sha256(path.join(pack, name)) !== sum) fail(`its release's ${name} isn't what box.json says.`);
}
for (const [bundle, files] of Object.entries(box.bundles ?? {})) {
  for (const [name, sum] of Object.entries(files)) {
    if (sha256(path.join(pack, bundle, name)) !== sum) fail(`its release's ${bundle}/${name} isn't what box.json says.`);
  }
}
for (const name of ["bin/kuvo-box", "bin/kuvo-start", "bin/box-version"]) if (!Object.hasOwn(box.files, name)) fail(`its release's box.json names no ${name}.`);
if (!box.bundles?.["bin/Kuvo Helper.app"]) fail("its release's box.json names no Kuvo Helper.");
// All targets must be named, but only the local pack belongs in the app.
const beside = (what, packRef) => {
  const name = path.posix.basename(new URL(packRef.url).pathname);
  const file = path.join(release, name);
  if (!fs.existsSync(file)) fail(`its release names ${what} (${name}) but doesn't carry it.`);
  if (packRef.sha256 !== sha256(file) || (packRef.size !== undefined && packRef.size !== fs.statSync(file).size)) fail(`its release's ${name} isn't the one boxes.json names for ${what}.`);
};
const required = ["aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-musl", "x86_64-unknown-linux-musl", "x86_64-pc-windows-gnullvm", "aarch64-pc-windows-gnullvm"];
for (const target of required) if (!manifest.packs?.[target]) fail(`its release has no ${target} pack.`);
if (manifest.pack.sha256 !== manifest.packs["aarch64-apple-darwin"].sha256) fail("its primary pack isn't the Apple silicon target pack.");
if (manifest.spreads && !manifest.bridge) fail("a shareable release has no signed bridge.");
const local = manifest.packs["aarch64-apple-darwin"];
if (manifest.kuvo === "box/2" && (manifest.pack.url !== local.url || manifest.pack.size !== local.size)) fail("its primary pack must name the Apple silicon target directly.");
if (path.posix.basename(new URL(local.url).pathname) !== `box-${version}-aarch64-apple-darwin.tar.gz`) fail("unexpected Apple silicon pack name.");
beside("the Apple silicon pack", local);
// Notarization also opens archives inside the app. Legacy repair media belong on the feed.
for (const name of fs.readdirSync(release)) {
  if (name.endsWith(".tar.gz") && name !== `box-${version}-aarch64-apple-darwin.tar.gz`) fail(`unexpected pack in the Mac app: ${name}.`);
}
// COMPAT(2027-03-11): Returning computers still need a separately signed bridge record.
if (manifest.bridge) {
  const bridge = JSON.parse(manifest.bridge);
  const bytes = Buffer.from(bridge.manifest, "base64");
  if (!Buffer.from(bridge.key, "base64").equals(Buffer.from(boxes.key, "base64")) ||
      !crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), key, Buffer.from(bridge.signature, "base64"))) {
    fail("the bridge isn't signed with the release key.");
  }
}
// And the program kuvo-install hands a Mac's making and moving to (it stages the Mac's pack as an
// update does): without it, kuvo-install refuses.
if (manifest.launch === "rust" && !fs.lstatSync(path.join(release, "kuvo-install-bin"), { throwIfNoEntry: false })?.isFile()) fail("its release starts Rust, and has no kuvo-install-bin, which installs it on a Mac.");
if (!manifest.darwin?.aarch64?.url) fail("its release names no engine for a Mac.");
if (manifest.launch !== "rust" || box.launch !== "rust") fail("its release is not native.");
let pins;
{
  // A Rust release's pins live in the Rust keeper, not in the frozen compatibility link.
  const source = fs.readFileSync(rustManifest, "utf8");
  const list = source.match(/pub const UPDATE_KEYS: &\[&str\] = &\[([^\]]*)\];/s);
  if (!list) fail("the Rust release pins (UPDATE_KEYS) couldn't be read.");
  pins = list[1].split(",").map(name => name.trim()).filter(Boolean).map(name => {
    if (!/^[A-Z_0-9]+$/.test(name)) fail("a Rust release pin name couldn't be read.");
    const pin = source.match(new RegExp('^pub(?:\\([a-z]+\\))? const ' + name + ': &str = "([^"]*)";$', "m"));
    if (!pin) fail("a Rust release pin value couldn't be read.");
    return pin[1];
  }).filter(Boolean);
}
const trusted = pins.some(each => Buffer.from(each, "base64").equals(Buffer.from(boxes.key, "base64url")));
console.log(trusted ? "the box releases' key" : "a key no box trusts for an update");
EOF
KEY_SAYS=$("$NODE" "$work/release.mjs" "$RELEASE" "$work/pack" "$VERSION" box/crates/kuvo_keeper/src/manifest.rs) || exit 1
HELPER="$work/pack/bin/Kuvo Helper.app"
test -d "$HELPER" || fail "its release's pack has no Kuvo Helper (bin/Kuvo Helper.app)."
codesign --verify --deep --strict "$HELPER" || fail "Kuvo Helper, as packed, isn't signed as it was."
[ "$(identifier "$HELPER")" = "$ID.box" ] || fail "Kuvo Helper is signed as $(identifier "$HELPER"), not as $ID.box."
# The copy of Kuvo Helper in the app itself (docs/architecture/mac-permissions.md): Kuvo Helper to macOS,
# so what's allowed it is allowed the box's own, and the one macOS finds first, always.
IN_APP="$APP/Contents/Library/Kuvo Helper.app"
test -d "$IN_APP" || fail "it carries no Kuvo Helper for macOS to list (Contents/Library/Kuvo Helper.app)."
codesign --verify --deep --strict "$IN_APP" || fail "the Kuvo Helper it carries itself isn't signed as it was."
[ "$(plutil -extract CFBundleIdentifier raw -o - "$IN_APP/Contents/Info.plist")" = "$ID.box" ] || fail "the Kuvo Helper it carries itself has another bundle ID than $ID.box."
[ "$(identifier "$IN_APP")" = "$ID.box" ] || fail "the Kuvo Helper it carries itself is signed as $(identifier "$IN_APP"), not as $ID.box."
[ "$(plutil -extract CFBundleVersion raw -o - "$IN_APP/Contents/Info.plist")" = 1000 ] || fail "the Kuvo Helper it carries itself isn't build 1000: macOS would list another copy."
[ "$(lipo -archs "$IN_APP/Contents/MacOS/Kuvo Helper")" = arm64 ] || fail "the Kuvo Helper it carries itself isn't for Apple silicon alone."
requirement() { codesign -d -r- "$1" 2>/dev/null | sed -n 's/^#* *designated => //p'; }
entitlements() { codesign -d --entitlements - --xml "$1" 2>/dev/null; }
# (Signed ad hoc, each is known by its own hash alone: only a real identity's can be the same.)
if ! signed "$HELPER" | grep -q '^Signature=adhoc$' || ! signed "$IN_APP" | grep -q '^Signature=adhoc$'; then
    [ "$(requirement "$IN_APP")" = "$(requirement "$HELPER")" ] || fail "its two Kuvo Helpers aren't one program to macOS: $(requirement "$IN_APP") and $(requirement "$HELPER")."
fi
[ "$(entitlements "$IN_APP")" = "$(entitlements "$HELPER")" ] || fail "its two Kuvo Helpers have different entitlements."
for helper in "$HELPER" "$IN_APP"; do scripts/check-helper.sh "$helper" || fail "a Kuvo Helper couldn't ask macOS for what agents reach."; done
INSTALLER="$RELEASE/kuvo-install-bin"
if [ -e "$INSTALLER" ]; then
    [ -x "$INSTALLER" ] || fail "its release's kuvo-install-bin can't be run."
    lipo "$INSTALLER" -verify_arch arm64 2>/dev/null || fail "its release's kuvo-install-bin isn't for Apple silicon."
    codesign --verify --strict "$INSTALLER" || fail "its release's kuvo-install-bin isn't signed."
fi

echo "Checked $APP: $ID $VERSION, signed $SIGNER; kuvo-keys; Sparkle $SPARKLE_VERSION $FEED_SAY; the box's $VERSION release (signed with $KEY_SAYS) with Kuvo Helper."
[ "$RUN" = 1 ] || exit 0

# The dry run: a copy with an ID of its own, in a home of its own. Never the bundle itself, which
# as Kuvo would set up the real ~/.kuvo-code.
. scripts/real-app-guard.sh
COPY_ID="$ID.check"
ROOT=".kuvo-code-check"
COPY="$work/copy/Kuvo.app"
COPY_HOME="$work/home"
real_app_guard "scripts/check-desktop-app.sh" "$COPY_ID" "$ROOT" "$COPY_HOME/$ROOT" "$COPY"
mkdir -p "$work/copy" "$COPY_HOME" "$work/tmp"
ditto "$APP" "$COPY"
plutil -replace CFBundleIdentifier -string "$COPY_ID" "$COPY/Contents/Info.plist"
# (As the build signs the app ad hoc: without the hardened runtime, scripts/sign-desktop-app.sh says why.)
codesign --force --sign - --identifier "$COPY_ID" "$COPY"
# (Only what it needs of this shell's: no KUVO_* variables, and no home but its own.)
asked() { env -i PATH="/usr/bin:/bin:/usr/sbin:/sbin" HOME="$COPY_HOME" TMPDIR="$work/tmp" "$@" "$COPY/Contents/MacOS/$EXECUTABLE" --install-status; }

if asked env >"$work/refused" 2>&1; then
    cat "$work/refused" >&2
    fail "a copy of the app with no root of its own ran its installer."
fi
[ ! -e "$COPY_HOME/.kuvo-code" ] && [ ! -e "$COPY_HOME/$ROOT" ] || fail "a copy of the app with no root of its own wrote in its home."
echo "A copy with no root of its own installs nothing: $(tail -n 1 "$work/refused")"

asked env KUVO_DEMO_MACHINE_ROOT="$ROOT" >"$work/said" 2>&1 || { cat "$work/said" >&2; fail "the copy's installer gave no answer."; }
cat "$work/said"
grep -qx "verdict: fresh" "$work/said" && grep -qx "verb: new" "$work/said" || fail "a new home wasn't judged fresh, with new to run."
[ ! -e "$COPY_HOME/.kuvo-code" ] || fail "the copy wrote in its home's .kuvo-code, not in its own root."
echo "The copy ($COPY_ID, in a home of its own) reached its installer: a new Mac, to be set up with new."
