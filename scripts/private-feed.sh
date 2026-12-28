#!/bin/sh
# A private update feed on this Mac for the user's own copy of the desktop app, before the first
# release with a feed (0.8): their Kuvo (run.kuvo.code, signed with the Developer ID the
# public releases have) reads it over the tailnet and updates itself from it like anyone's: through its Mac's own
# Kuvo, which reads boxes.json (naming the app's zip), or through Sparkle where that doesn't yet.
# Nothing is published: the feed and its disk images stay in a folder on this Mac, served on
# 127.0.0.1 and, through `tailscale serve`, over https to the user's tailnet only.
#
#   scripts/private-feed.sh setup      once, in your Terminal: the folder, the feed's update key
#                                      (made here, kept in the login keychain), and a login agent
#                                      serving the folder on 127.0.0.1:$PORT; then prints the
#                                      `tailscale serve` command to run yourself
#   scripts/private-feed.sh build [VERSION]
#                                      in your Terminal, for each build: Kuvo for your own Mac,
#                                      reading the private feed, signed with your Developer
#                                      ID, its box release with the box key,
#                                      then its disk image signed with the feed's key and put in
#                                      the feed. VERSION like 0.8.0-beta.4; by default the next
#                                      beta after the feed's newest. A heavy build.
#   scripts/private-feed.sh status     what's in the feed, and whether it's served
#   scripts/private-feed.sh prune      what `build` does last: only the newest builds stay, and every
#                                      pack one of them names (a bridge is an earlier version's)
#   scripts/private-feed.sh uninstall [--key]
#                                      the login agent and the folder go (and it prints the
#                                      command that stops `tailscale serve`); the feed's key only
#                                      with --key: a copy built for it trusts no other
#   scripts/private-feed.sh dry-run    the proof, with nothing real. The build takes its own turns.
#                                      A temporary keychain and key, a test bundle ID,
#                                      ad hoc signing, a feed on 127.0.0.1; two builds put in the
#                                      feed by `build`, and the first, opened by its program,
#                                      finds the second and installs it over itself. All of it
#                                      goes when it ends. With SIGN_IDENTITY (in your Terminal),
#                                      the copies are signed with it, as your own copy is.
#
#   SIGN_IDENTITY   the identity your copy is signed with (default "Developer ID Application", as
#                   codesign finds it in your keychain: name one by its SHA-1 when there are two).
#                   Never another kind, like Apple Development: Kuvo Helper couldn't read the
#                   Keychain items of a Mac that runs a public release, so a build is refused
#                   (scripts/helper-requirement.sh)
#   PORT            the local server's port (default 8790; the dry run's 8791); the tailnet's is 8443
#   BUILD_HOME      absolute path to developer files (default ~/.kuvo-code-build, as in rust-release.sh)
#   RUST_PROGRAMS, TYPESCRIPT_BRIDGE   for `build`: the Rust release carried in the app, as
#                   scripts/build-desktop-app.sh takes them; every pack it signs goes in the feed.
#                   Unset, they're the folders built for the version, where both are there:
#                   ~/.kuvo-code-build/rust-release/<VERSION>/programs (rust-program-<target>/…, as
#                   scripts/rust-release.sh stages them) and …/bridge (the TypeScript bridge's signed
#                   boxes.json and its pack). From 0.8 a build carrying no Rust release is refused:
#                   it would put every computer that takes it back on the TypeScript box.
#
# Where it keeps things: ~/Library/Application Support/KuvoPrivateFeed (feed/ is what's served:
# appcast.xml, boxes.json, the last three disk images and the box packs they name; builds/, each kept
# build's boxes.json; feed-url; server.log), the login
# agent ~/Library/LaunchAgents/run.kuvo.private-feed.plist, and the keychain item "Kuvo private
# update feed key". Keys never go on a command line or in a file: each is read from the keychain
# inside this script.
set -eu
SELF=$(cd "$(dirname "$0")" && pwd -P)/$(basename "$0")
cd "$(dirname "$SELF")/.."

if [ "${1:-}" = dry-run ]; then PORT="${PORT:-8791}"; else PORT="${PORT:-8790}"; fi
TAILNET_PORT=8443
KEEP=3
LABEL=run.kuvo.private-feed
KEY_SERVICE="Kuvo private update feed key"
KEY_ACCOUNT=kuvo-private-feed
TAILSCALE=/Applications/Tailscale.app/Contents/MacOS/Tailscale
NODE="${NODE:-node}"

# The dry run (PRIVATE_FEED_TEST: its own folder) changes only what makes it real: the bundle ID,
# the signing, the keychain, the feed's address, and where the login agent's plist goes.
TEST="${PRIVATE_FEED_TEST:-}"
if [ -n "$TEST" ]; then
    ROOT="$TEST/root"
    KEYCHAIN="$TEST/test.keychain-db"
    AGENT="$TEST/$LABEL.plist"
    APP_ID=run.kuvo.code.privatefeedtest
    IDENTITY="${SIGN_IDENTITY:--}"
    KEEP="${PRIVATE_FEED_KEEP:-1}"
    BUILD_HOME="$TEST"
    RUST_RELEASES="$BUILD_HOME/rust-release"
else
    ROOT="$HOME/Library/Application Support/KuvoPrivateFeed"
    BUILD_HOME="${BUILD_HOME:-$HOME/.kuvo-code-build}"
    RUST_RELEASES="$BUILD_HOME/rust-release"
    KEYCHAIN=""
    AGENT="$HOME/Library/LaunchAgents/$LABEL.plist"
    APP_ID=run.kuvo.code
    IDENTITY="${SIGN_IDENTITY:-Developer ID Application}"
fi
FEED_DIR="$ROOT/feed"

say() { printf '%s\n' "$*"; }
die() { printf 'private-feed: %s\n' "$*" >&2; exit 1; }
case "$BUILD_HOME" in /*) ;; *) die "BUILD_HOME must be an absolute path." ;; esac

# The feed's update key: an Ed25519 key's 32-byte seed, in base64, as Sparkle's sign_update reads
# one. Only in the keychain; its public half is worked out from it when it's needed.
BOX_KEY_SERVICE="Kuvo Code box signing key"
box_key() { security find-generic-password -s "$BOX_KEY_SERVICE" -a kuvo-box -w ${KEYCHAIN:+"$KEYCHAIN"} | base64 -d; }
has_key() { security find-generic-password -s "$KEY_SERVICE" -a "$KEY_ACCOUNT" ${KEYCHAIN:+"$KEYCHAIN"} >/dev/null 2>&1; }
private_key() { security find-generic-password -s "$KEY_SERVICE" -a "$KEY_ACCOUNT" -w ${KEYCHAIN:+"$KEYCHAIN"}; }
public_key() {
    private_key | "$NODE" -e '
const crypto = require("node:crypto");
const seed = Buffer.from(require("node:fs").readFileSync(0, "utf8").trim(), "base64");
if (seed.length !== 32) { console.error("private-feed: the key in the keychain is not an Ed25519 seed."); process.exit(1); }
const key = crypto.createPrivateKey({ key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), seed]), format: "der", type: "pkcs8" });
process.stdout.write(Buffer.from(crypto.createPublicKey(key).export({ format: "jwk" }).x, "base64url").toString("base64"));
'
}
make_key() {
    if has_key; then
        say "The feed's update key is in the keychain already (\"$KEY_SERVICE\"): kept."
        return
    fi
    seed=$("$NODE" -e 'process.stdout.write(Buffer.from(require("node:crypto").generateKeyPairSync("ed25519").privateKey.export({ format: "jwk" }).d, "base64url").toString("base64"))')
    # (Through security's standard input, never its command line.)
    printf 'add-generic-password -s "%s" -a "%s" -l "%s" -w "%s" %s\n' "$KEY_SERVICE" "$KEY_ACCOUNT" "$KEY_SERVICE" "$seed" "${KEYCHAIN:+\"$KEYCHAIN\"}" | security -i
    seed=""
    has_key || die "the feed's update key couldn't be put in the keychain."
    say "Made the feed's update key, in the keychain as \"$KEY_SERVICE\"."
}

# The login agent: Python's file server, on 127.0.0.1 only, serving feed/ (the tailnet reaches it
# through `tailscale serve`, which Tailscale.app can do for a port, not a folder).
write_agent() {
    mkdir -p "$(dirname "$AGENT")"
    cat >"$AGENT.new" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/python3</string><string>-I</string><string>-m</string><string>http.server</string>
    <string>$PORT</string><string>--bind</string><string>127.0.0.1</string>
    <string>--directory</string><string>$FEED_DIR</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>$ROOT/server.log</string>
  <key>StandardErrorPath</key><string>$ROOT/server.log</string>
</dict>
</plist>
EOF
    plutil -lint "$AGENT.new" >/dev/null
    mv "$AGENT.new" "$AGENT"
}

feed_url() { cat "$ROOT/feed-url" 2>/dev/null || die "no private feed here yet: scripts/private-feed.sh setup first."; }
# The feed's folder on the web: where its disk images and box packs are downloaded from.
feed_base() { u=$(feed_url); printf '%s' "${u%/appcast.xml}"; }

serve_command() { printf '%s serve --bg --https=%s http://127.0.0.1:%s' "$TAILSCALE" "$TAILNET_PORT" "$PORT"; }

setup() {
    mkdir -p "$FEED_DIR"
    make_key
    if [ -n "$TEST" ]; then
        url="http://127.0.0.1:$PORT/appcast.xml"
    else
        # This Mac's name on the tailnet, as Tailscale has it (MagicDNS, with its https certificate).
        name=$("$TAILSCALE" status --json | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["Self"]["DNSName"].rstrip("."))') ||
            die "Tailscale didn't say this Mac's name on the tailnet: is it running and signed in?"
        url="https://$name:$TAILNET_PORT/appcast.xml"
    fi
    printf '%s\n' "$url" >"$ROOT/feed-url"
    write_agent
    if [ -z "$TEST" ]; then
        launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
        launchctl bootstrap "gui/$(id -u)" "$AGENT"
        curl -fsS --retry 10 --retry-connrefused --retry-delay 1 -o /dev/null "http://127.0.0.1:$PORT/" ||
            die "the login agent ($LABEL) isn't serving on 127.0.0.1:$PORT: $ROOT/server.log says why."
        say "Serving $FEED_DIR on 127.0.0.1:$PORT (login agent $LABEL)."
        say ""
        say "Once, to reach it from your other Macs on the tailnet (https, tailnet only, nothing public), run:"
        say "  $(serve_command)"
        say "Your copy will read $url"
    fi
}

# The feed's live appcast and box manifest: from a build after 0.8.0 on, the -current ones (appcast.xml
# and boxes.json then stay as the last build before it left them, as on GitHub: docs/releases.md).
live_appcast() { if [ -f "$FEED_DIR/appcast-current.xml" ]; then echo "$FEED_DIR/appcast-current.xml"; else echo "$FEED_DIR/appcast.xml"; fi; }
live_boxes() { if [ -f "$FEED_DIR/boxes-current.json" ]; then echo "$FEED_DIR/boxes-current.json"; else echo "$FEED_DIR/boxes.json"; fi; }

# The newest version in the feed (its shortVersionString), or nothing.
newest_in_feed() {
    [ -f "$(live_appcast)" ] || return 0
    sed -n 's|.*<sparkle:shortVersionString>\(.*\)</sparkle:shortVersionString>.*|\1|p' "$(live_appcast)" | head -n 1
}

# Sparkle's order (scripts/merge-appcast.py's): exits 1 when $1 isn't newer than $2.
newer() {
    python3 -I - "$PWD/scripts/merge-appcast.py" "$(./scripts/build-version.sh "$1")" "$(./scripts/build-version.sh "$2")" <<'EOF'
import importlib.util, sys
spec = importlib.util.spec_from_file_location("merge", sys.argv[1])
merge = importlib.util.module_from_spec(spec)
spec.loader.exec_module(merge)
key = lambda build: merge.build(f"<sparkle:version>{build}</sparkle:version>")
sys.exit(0 if key(sys.argv[2]) > key(sys.argv[3]) else 1)
EOF
}

# The builds in the feed's folder past the newest $KEEP, in Sparkle's order.
past_keep() {
    ls "$FEED_DIR" | sed -n 's/^Kuvo-\(.*\)\.dmg$/\1/p' | python3 -I -c '
import importlib.util, subprocess, sys
spec = importlib.util.spec_from_file_location("merge", sys.argv[1])
merge = importlib.util.module_from_spec(spec)
spec.loader.exec_module(merge)
def key(version):
    build = subprocess.run(["./scripts/build-version.sh", version], capture_output=True, text=True, check=True).stdout.strip()
    return merge.build(f"<sparkle:version>{build}</sparkle:version>")
versions = sorted((line.strip() for line in sys.stdin if line.strip()), key=key, reverse=True)
print("\n".join(versions[int(sys.argv[2]):]))
' "$PWD/scripts/merge-appcast.py" "$KEEP"
}

# The packs the builds kept in the feed name, one a line: every pack each one's boxes.json names
# (its compatibility pack, its targets', its TypeScript bridge's, which is an earlier version's),
# and the served boxes.json's. Each build's manifest is the one `build` recorded in builds/, or the
# served one where it's that build's. Exits 3 when a kept build's manifest isn't known (a build put
# in the feed before they were recorded): then no pack can be shown unnamed.
kept_names() {
    ls "$FEED_DIR" | sed -n 's/^Kuvo-\(.*\)\.dmg$/\1/p' | "$NODE" -e '
const fs = require("node:fs"), path = require("node:path");
const [feed, builds] = process.argv.slice(1);
const read = file => { try { return JSON.parse(Buffer.from(JSON.parse(fs.readFileSync(file, "utf8")).manifest, "base64")); } catch { return undefined; } };
const name = url => new URL(url).pathname.split("/").pop();
const names = manifest => [manifest.pack, ...Object.values(manifest.packs ?? {}), ...Object.values(manifest.apps ?? {}),
  ...(manifest.bridge ? [JSON.parse(Buffer.from(JSON.parse(manifest.bridge).manifest, "base64")).pack] : [])].map(pack => name(pack.url));
const served = ["boxes.json", "boxes-current.json"].map(file => read(path.join(feed, file))).filter(Boolean);
const kept = new Set(served.flatMap(names));
for (const version of fs.readFileSync(0, "utf8").split("\n").filter(Boolean)) {
  const manifest = read(path.join(builds, `${version}.json`)) ?? served.find(one => one.version === version);
  if (!manifest) process.exit(3);
  for (const pack of names(manifest)) kept.add(pack);
}
process.stdout.write([...kept].join("\n"));
' "$FEED_DIR" "$ROOT/builds"
}

# Only the newest few builds stay (a copy downloading the last one when this lands still finds it),
# and a pack stays while any build kept names it.
prune() {
    for old in $(past_keep); do
        # (A build a served appcast still offers stays: appcast.xml is the last build before 0.8.0's
        # for good once builds after it go in the live one.)
        if grep -qsF "/Kuvo-$old.dmg\"" "$FEED_DIR/appcast.xml" "$FEED_DIR/appcast-current.xml"; then continue; fi
        rm -f "$FEED_DIR/Kuvo-$old.dmg" "$ROOT/builds/$old.json"
        say "Removed $old from the feed's folder."
    done
    rc=0
    names=$(kept_names) || rc=$?
    case $rc in
        0) ;;
        3) say "A build kept in the feed was put there before its manifest was recorded: kept every pack."; return 0 ;;
        *) say "The kept builds' manifests couldn't be read: kept every pack."; return 0 ;;
    esac
    for pack in "$FEED_DIR"/box-*.tar.gz "$FEED_DIR"/app-*.zip; do
        [ -e "$pack" ] || continue
        printf '%s\n' "$names" | grep -qxF "$(basename "$pack")" || rm -f "$pack"
    done
}

# Whether the Macs that run Kuvo would let this Helper read their Keychain items. (The dry run signs
# ad hoc, with a bundle ID of its own: checked only against a requirement it's given.)
helper_fits() {
    [ -z "$TEST" ] || [ -n "${HELPER_REQUIREMENT:-}" ] || return 0
    ./scripts/helper-requirement.sh "$@"
}

build() {
    umask 022
    [ -d "$FEED_DIR" ] || die "no private feed here yet: scripts/private-feed.sh setup first."
    helper_fits --identity "$IDENTITY" ||
        die "Kuvo Helper signed with \"$IDENTITY\" would lock Macs out of their own keys. Nothing was built."
    lock="$ROOT/build.lock"
    /usr/bin/shlock -f "$lock" -p "$$" || die "another build of this private feed is running."
    work=""
    trap '[ -z "$work" ] || rm -rf "$work"; rm -f "$lock"' EXIT
    trap 'exit 130' INT TERM HUP
    url=$(feed_url)
    base=$(feed_base)
    current=$(newest_in_feed)
    # An interrupted publish may have exposed the box manifest before the appcast. Never
    # replace a pack under a version either manifest has already advertised.
    if [ -e "$(live_boxes)" ]; then
        box_current=$("$NODE" -e '
const fs = require("node:fs");
const envelope = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
const { version } = JSON.parse(Buffer.from(envelope.manifest, "base64"));
if (typeof version !== "string" || !/^\d+\.\d+\.\d+-beta\.\d+$/.test(version)) process.exit(1);
process.stdout.write(version);
' "$(live_boxes)") || die "can't read the current box release in the private feed."
        if [ -z "$current" ] || newer "$box_current" "$current"; then current=$box_current; fi
    fi
    if [ $# -ge 1 ]; then
        VERSION=$1
    else
        case "$current" in
            *-beta.*) VERSION="${current%-beta.*}-beta.$((${current##*-beta.} + 1))" ;;
            *) die "name the version: scripts/private-feed.sh build 0.8.0-beta.3 (the feed has ${current:-nothing yet})." ;;
        esac
    fi
    # (Betas only: a box that took a private 0.8.0 would never take the real 0.8.0 as newer.)
    printf '%s' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+-beta\.[0-9]+$' ||
        die "a private build's version is a beta, like 0.8.0-beta.3, never $VERSION: the release keeps its own versions."
    if [ -n "$current" ] && ! newer "$VERSION" "$current"; then
        die "$VERSION isn't newer than the feed's $current."
    fi
    # (After 0.8.0, a build goes in the live feeds only: computers before 0.8.0 aren't offered it, as
    # they never take a release after it before 0.8.0 itself. Its app reads appcast.xml as every app
    # does, and the live one beside it once Kuvo on its Mac says it runs 0.8.0: docs/releases.md.)
    lane=$("$NODE" scripts/release-lanes.mjs lane "$VERSION") || die "$VERSION isn't a release's version."
    live_url=""
    if [ "$lane" != before ]; then live_url="$base/appcast-current.xml"; fi
    # The Rust release the app carries: as given, or the folders built for this version.
    if [ -z "${RUST_PROGRAMS:-}" ]; then
        prepared="$RUST_RELEASES/$VERSION"
        if [ -d "$prepared/programs" ] && [ -d "$prepared/bridge" ]; then
            RUST_PROGRAMS="$prepared/programs"
            TYPESCRIPT_BRIDGE="${TYPESCRIPT_BRIDGE:-$prepared/bridge}"
            say "The Rust release: the programs in $RUST_PROGRAMS, the TypeScript bridge in $TYPESCRIPT_BRIDGE."
        elif [ -d "$prepared/programs" ] || [ -d "$prepared/bridge" ]; then
            die "$prepared has only one of programs/ and bridge/: a Rust release takes both. Nothing was built."
        fi
    fi
    # COMPAT(2027-03-11): Require the signed transition pack until all supported returning releases can read native packs.
    if [ -z "${RUST_PROGRAMS:-}" ] || [ -z "${TYPESCRIPT_BRIDGE:-}" ]; then
        die "$VERSION needs staged Rust programs and a stored signed bridge. Put both in $RUST_RELEASES/$VERSION/{programs,bridge} or give RUST_PROGRAMS and TYPESCRIPT_BRIDGE. Nothing was built."
    fi

    # The box sends the crash event, not the desktop. Check the stamps of the prebuilt boxes
    # before signing or publishing. A staged release may have been built from an earlier commit.
    app_commit=$(git rev-parse HEAD)
    if [ -n "${RUST_PROGRAMS:-}" ]; then
        box_commit="$app_commit"
        built_from="$(dirname "$RUST_PROGRAMS")/built-from"
        if [ -f "$built_from" ]; then
            box_commit=$(sed -n '1s/^commit //p' "$built_from")
        fi
        ./scripts/rust-release.sh check-stamp "$RUST_PROGRAMS" "$box_commit" ||
            die "the Rust release has missing or incorrect commit stamps: build it with scripts/rust-release.sh."
    fi

    has_key || die "no private feed here yet: scripts/private-feed.sh setup first."
    mkdir -p "$BUILD_HOME"
    work=$(mktemp -d "$BUILD_HOME/.private-feed.XXXXXXXX")
    mkdir "$work/tmp"
    export TMPDIR="$work/tmp"
    PUBLIC=$(public_key)
    say "Building Kuvo $VERSION ($APP_ID) reading $url."
    # The box releases' key, as every signed build reads it (never on a command line): without
    # it the box on your Mac wouldn't take the release the app carries, nor would the release take
    # the bridge, which is signed with it. (The dry run's, from its own keychain.)
    unset BOX_KEY
    BOX_KEY="$(box_key)" || BOX_KEY=""
    case "$BOX_KEY" in *"PRIVATE KEY"*) ;; *) die "the box releases' key (\"$BOX_KEY_SERVICE\") isn't in the keychain, or couldn't be read." ;; esac
    GITHUB_SHA="$app_commit" KUVO_BOX_SIGNING_KEY="$BOX_KEY" PRIVATE_FEED=1 KUVO_BOX_SPREADS=1 SIGN_IDENTITY="$IDENTITY" APP_ID="$APP_ID" VERSION="$VERSION" OUT="$work/build" FEED_URL="$url" CURRENT_FEED_URL="$live_url" \
        UPDATE_PUBLIC_KEY="$PUBLIC" BOX_URL="$base/box-$VERSION.tar.gz" RUST_PROGRAMS="${RUST_PROGRAMS:-}" TYPESCRIPT_BRIDGE="${TYPESCRIPT_BRIDGE:-}" \
        ./scripts/build-desktop-app.sh
    BOX_KEY=""
    APP="$work/build/Kuvo.app"

    # The disk image, as the release makes it, and its feed item signed with the feed's key. The
    # item is for every copy reading this feed (no beta channel: a copy with betas off still gets
    # it) and links to no release page (there's none).
    DMG="Kuvo-$VERSION.dmg"
    APP="$APP" DMG="$work/$DMG" SIGN_IDENTITY="$IDENTITY" ./scripts/build-dmg.sh
    commit=$(git rev-parse --short HEAD)
    [ -z "$(git status --porcelain --untracked-files=no)" ] || commit="$commit with changes not committed"
    printf 'Kuvo %s for your own Mac, built from %s.\n' "$VERSION" "$commit" >"$work/notes.md"
    # (The feed's key, read here: never an empty one, which appcast.sh would take as "sign with
    # Sparkle's own key from the keychain", the real one on a Mac that has it.)
    feed_key=$(private_key) || die "the feed's update key couldn't be read from the keychain."
    [ -n "$feed_key" ] || die "the feed's update key in the keychain is empty."
    SPARKLE_PRIVATE_KEY="$feed_key" ./scripts/appcast.sh "$VERSION" "$work/$DMG" "$base/$DMG" "$work/notes.md" >"$work/signed.xml"
    feed_key=""
    sed -e '/<sparkle:channel>/d' -e '/<sparkle:fullReleaseNotesLink>/d' "$work/signed.xml" >"$work/item.xml"
    python3 scripts/merge-appcast.py "$work/item.xml" "$(live_appcast)" >"$work/appcast.xml"
    [ "$(sed -n 's|.*<sparkle:shortVersionString>\(.*\)</sparkle:shortVersionString>.*|\1|p' "$work/appcast.xml" | head -n 1)" = "$VERSION" ] ||
        die "the feed written doesn't offer $VERSION."

    # Check the Mac update budget and sign the manifest before publishing any files.
    release="$APP/Contents/Resources/box-release"
    mac_pack="app-$VERSION-aarch64-apple-darwin.zip"
    ditto -c -k --keepParent "$APP" "$work/$mac_pack"
    python3 scripts/release-modes.py "$work/$mac_pack"
    printf '%s\n' "$app_commit" >"$work/$mac_pack.built-from"
    BOX_KEY="$(box_key)" || die "the box release signing key couldn't be read."
    KUVO_BOX_SIGNING_KEY="$BOX_KEY" "$NODE" scripts/sign-box.mjs --schedule "$release/boxes.json" >"$work/boxes.scheduled.json"
    KUVO_BOX_SIGNING_KEY="$BOX_KEY" "$NODE" scripts/sign-box.mjs --apps "$work/boxes.scheduled.json" "$base" "$work/$mac_pack" --some >"$work/boxes.json"
    BOX_KEY=""

    # What each Mac's pack really carries, before any of it is where a Mac could take it.
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        mkdir -p "$work/helper/$target"
        tar -xzf "$work/build/feed-packs/box-$VERSION-$target.tar.gz" -C "$work/helper/$target" "bin/Kuvo Helper.app" ||
            die "the $target pack has no Kuvo Helper. Nothing was published."
        helper_fits "$work/helper/$target/bin/Kuvo Helper.app" ||
            die "the $target pack's Kuvo Helper would lock Macs out of their own keys. Nothing was published."
    done

    # Publish every target, the primary pack and the bridge before the manifests that name them.
    for pack in "$work/$DMG" "$work/build/feed-packs"/box-*.tar.gz "$work/$mac_pack"; do
        name=$(basename "$pack")
        cp "$pack" "$FEED_DIR/$name.partial"
        mv "$FEED_DIR/$name.partial" "$FEED_DIR/$name"
    done
    # (Its manifest, kept beside the feed while the build is in it: every pack it names stays.)
    mkdir -p "$ROOT/builds"
    cp "$work/boxes.json" "$ROOT/builds/$VERSION.json"
    if [ "$lane" = before ]; then names="boxes.json appcast.xml"; else names="boxes-current.json appcast-current.xml"; fi
    for name in $names; do
        case "$name" in boxes*) from="$work/boxes.json" ;; *) from="$work/appcast.xml" ;; esac
        cp "$from" "$FEED_DIR/$name.new"
        mv "$FEED_DIR/$name.new" "$FEED_DIR/$name"
    done

    prune
    # (The server's log, kept small.)
    if [ -f "$ROOT/server.log" ] && [ "$(wc -c <"$ROOT/server.log")" -gt 1000000 ]; then : >"$ROOT/server.log"; fi

    say "In the private feed: Kuvo $VERSION (${live_url:-$url})."
    say "Signed box release: $base/$(basename "$(live_boxes)")"
    say "Your copy finds it at its next check, or now with Kuvo › Check for Updates…"
    say "A first install, on your MacBook: $base/$DMG"
}

status() {
    say "Folder: $ROOT"
    if [ -f "$ROOT/feed-url" ]; then say "Feed: $(feed_url)"; else say "Feed: none (scripts/private-feed.sh setup)"; fi
    say "Newest: $(newest_in_feed)"
    ls -l "$FEED_DIR" 2>/dev/null || true
    if has_key; then say "Key: \"$KEY_SERVICE\" in the keychain, public half $(public_key)"; else say "Key: none"; fi
    if curl -fsS -o /dev/null "http://127.0.0.1:$PORT/"; then say "Served on 127.0.0.1:$PORT."; else say "Not served on 127.0.0.1:$PORT."; fi
    "$TAILSCALE" serve status 2>/dev/null || true
}

uninstall() {
    if [ -z "$TEST" ]; then launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true; fi
    rm -f "$AGENT"
    rm -rf "$ROOT"
    if [ "${1:-}" = --key ]; then
        if has_key; then security delete-generic-password -s "$KEY_SERVICE" -a "$KEY_ACCOUNT" ${KEYCHAIN:+"$KEYCHAIN"} >/dev/null; fi
        say "Removed the feed's key: a copy built for this feed takes no update from a new one."
    elif has_key; then
        say "Kept the feed's key (\"$KEY_SERVICE\"), which your copy trusts: a new setup uses it again. --key removes it."
    fi
    say "Removed the login agent and $ROOT. To stop serving it on the tailnet:"
    say "  $TAILSCALE serve --https=$TAILNET_PORT off"
    say "A copy built for it keeps reading the feed's address, and finds nothing there."
}

# The proof (see the top). Everything in one temporary folder, and the test ID's defaults and
# caches, go when it ends; the copy it opens is quit by its PID.
dry_run() {
    . scripts/real-app-guard.sh
    ID=run.kuvo.code.privatefeedtest
    real_app_guard scripts/private-feed.sh "$ID"
    mkdir -p "$BUILD_HOME"
    test_dir=$(mktemp -d "$BUILD_HOME/.private-feed-test.XXXXXXXX")
    test_dir=$(cd "$test_dir" && pwd -P)
    SERVER="" APP_PID=""
    finish() {
        set +e
        [ -n "$APP_PID" ] && kill "$APP_PID" 2>/dev/null && wait "$APP_PID" 2>/dev/null
        [ -n "$SERVER" ] && kill "$SERVER" 2>/dev/null && wait "$SERVER" 2>/dev/null
        security delete-keychain "$test_dir/test.keychain-db" 2>/dev/null
        defaults delete "$ID" >/dev/null 2>&1
        for kept in "Caches/$ID" "HTTPStorages/$ID" "HTTPStorages/$ID.binarycookies" "Saved Application State/$ID.savedState" "WebKit/$ID" "Preferences/$ID.plist"; do
            rm -rf "$HOME/Library/$kept"
        done
        rm -rf "$test_dir"
    }
    trap finish EXIT
    trap 'exit 130' INT TERM HUP
    mkdir "$test_dir/tmp"
    export TMPDIR="$test_dir/tmp"
    run() { env PRIVATE_FEED_TEST="$test_dir" PORT="$PORT" "$SELF" "$@"; }

    # A keychain of its own (never on the search list), unlocked for the test.
    keychains_before=$(security list-keychains -d user)
    password=$("$NODE" -e 'process.stdout.write(require("node:crypto").randomBytes(18).toString("base64"))')
    printf 'create-keychain -p "%s" "%s"\nunlock-keychain -p "%s" "%s"\n' "$password" "$test_dir/test.keychain-db" "$password" "$test_dir/test.keychain-db" | security -i
    [ "$(security list-keychains -d user)" = "$keychains_before" ] || die "the test keychain went on the search list."
    # (No locking after a while idle: the builds take longer than its default.)
    security set-keychain-settings "$test_dir/test.keychain-db"
    # A box releases' key of its own, there as the real one is in the login keychain.
    box_pem=$("$NODE" -e 'process.stdout.write(Buffer.from(require("node:crypto").generateKeyPairSync("ed25519").privateKey.export({ type: "pkcs8", format: "pem" })).toString("base64"))')
    printf 'add-generic-password -s "%s" -a kuvo-box -w "%s" "%s"\n' "$BOX_KEY_SERVICE" "$box_pem" "$test_dir/test.keychain-db" | security -i
    box_pem=""

    run setup
    grep -q "<string>$test_dir/root/feed</string>" "$test_dir/$LABEL.plist" || die "the login agent doesn't serve the feed's folder."
    # The login agent's own command, by its PID (python's exec keeps it), as launchd would start it.
    python3 -I -c 'import os, plistlib, sys; args = plistlib.load(open(sys.argv[1], "rb"))["ProgramArguments"]; os.execv(args[0], args)' \
        "$test_dir/$LABEL.plist" >"$test_dir/server.log" 2>&1 &
    SERVER=$!

    # (Betas before 0.8.0, which Sparkle updates from appcast.xml with no box running; then one after it,
    # AFTER, which goes in the live feeds only, leaving appcast.xml and boxes.json as they were.)
    OLD=0.8.0-beta.901
    NEW=0.8.0-beta.902
    AFTER=9.0.0-beta.1
    # With no Rust release built for it, a build is refused before anything is made.
    if run build "$OLD" 2>"$test_dir/refused"; then die "a build carrying no Rust release was taken."; fi
    grep -q "needs staged Rust programs" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a build with no Rust release wasn't refused as such."; }
    [ ! -e "$test_dir/root/feed/boxes.json" ] || die "a refused build put a release in the feed."
    cat "$test_dir/refused"
    # The folders a build of the six programs leaves, for each version: stand-in programs (the dry
    # run never starts a box; the Mac's is an Apple silicon program, as the app's check asks), and
    # the TypeScript bridge, a release signed with the box releases' key and shared.
    mkdir "$test_dir/stand-in"
    # (The stamp as scripts/stamp-programs.py writes it: the commit, and a version padded to 36.)
    stamp="kuvo-release-stamp-v1:::$(git rev-parse --short=12 HEAD)$(printf '%-36s' "$NEW" | tr ' ' -) $(./scripts/marketplace-pin.sh)"
    printf 'static volatile char stamp[] = "%s"; int main(void) { return stamp[0] == 0; }\n' "$stamp" >"$test_dir/stand-in/main.c"
    cc -arch arm64 -o "$test_dir/stand-in/kuvo-box" "$test_dir/stand-in/main.c"
    BRIDGE=0.8.0-beta.900
    # This test does not execute a legacy program. Make a signed stand-in
    # bridge manifest and archive using only the test signing key.
    mkdir "$test_dir/stand-in/bridge"
    tar -czf "$test_dir/stand-in/bridge/box-$BRIDGE.tar.gz" -C box/resources/shared engine-pin.json
    "$NODE" --input-type=module - "$BRIDGE" "$PORT" "$test_dir/stand-in/bridge" box/resources/shared/engine-pin.json <<'EOF'
import fs from "node:fs";
import path from "node:path";
const [version, port, folder, pinFile] = process.argv.slice(2);
const pin = JSON.parse(fs.readFileSync(pinFile));
fs.writeFileSync(path.join(folder, "box.json"), JSON.stringify({ version, engine: pin.version, linux: pin.linux, darwin: pin.darwin }));
EOF
    KUVO_BOX_SIGNING_KEY="$(KEYCHAIN="$test_dir/test.keychain-db" box_key)" KUVO_BOX_SPREADS=1 "$NODE" scripts/sign-box.mjs \
        "$BRIDGE" "$test_dir/stand-in/bridge/box-$BRIDGE.tar.gz" "http://127.0.0.1:$PORT/box-$BRIDGE.tar.gz" \
        "$test_dir/stand-in/bridge/box.json" >"$test_dir/stand-in/bridge/boxes.json"
    for version in "$OLD" "$NEW" "$AFTER"; do
        prepared="$test_dir/rust-release/$version"
        for target in aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm; do
            mkdir -p "$prepared/programs/rust-program-$target"
            case "$target" in
                *-windows-*) for name in kuvo-box.exe kuvo-keeper.exe kuvo-starter.exe libunwind.dll; do printf 'stand-in %s %s\n' "$name" "$stamp" >"$prepared/programs/rust-program-$target/$name"; done ;;
                *) for name in kuvo-box kuvo-keeper; do cp "$test_dir/stand-in/kuvo-box" "$prepared/programs/rust-program-$target/$name"; done ;;
            esac
        done
        mkdir "$prepared/bridge"
        install -m 644 "$test_dir/stand-in/bridge/boxes.json" "$test_dir/stand-in/bridge/box-$BRIDGE.tar.gz" "$prepared/bridge/"
    done
    run build "$OLD"
    # (Its server, still up: it took the port, and nothing else answers there.)
    kill -0 "$SERVER" 2>/dev/null || { cat "$test_dir/server.log" >&2; die "the login agent's command didn't keep serving on 127.0.0.1:$PORT."; }
    curl -fsS -o /dev/null "http://127.0.0.1:$PORT/appcast.xml" || die "the feed isn't served on 127.0.0.1:$PORT."
    check_box_release() {
        base="http://127.0.0.1:$PORT"
        curl -fsS -o "$test_dir/boxes.json" "$base/${2:-boxes.json}"
        curl -fsS -o "$test_dir/pack.tgz" "$base/box-$1.tar.gz"
        "$NODE" --input-type=module - "$test_dir/boxes.json" "$test_dir/pack.tgz" "$1" "$base" "$BRIDGE" <<'EOF'
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";

const [manifestFile, packFile, version, base, bridgeVersion] = process.argv.slice(2);
const envelope = JSON.parse(fs.readFileSync(manifestFile, "utf8"));
const bytes = Buffer.from(envelope.manifest, "base64");
const manifest = JSON.parse(bytes.toString("utf8"));
const key = crypto.createPublicKey({ key: Buffer.concat([
    Buffer.from("302a300506032b6570032100", "hex"), Buffer.from(envelope.key, "base64"),
]), format: "der", type: "spki" });
assert.ok(crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), key, Buffer.from(envelope.signature, "base64")));
assert.equal(manifest.version, version);
assert.equal(manifest.spreads, true);
assert.equal(Date.parse(manifest.switchAt) - Date.parse(manifest.released), 0);
assert.equal(manifest.pack.url, `${base}/box-${version}.tar.gz`);
assert.equal(manifest.pack.sha256, crypto.createHash("sha256").update(fs.readFileSync(packFile)).digest("hex"));
// The Rust release built from the version's folders: every target's pack and the bridge's, served
// beside boxes.json as named.
assert.equal(manifest.launch, "rust");
assert.deepEqual(Object.keys(manifest.packs).sort(), ["aarch64-apple-darwin", "aarch64-pc-windows-gnullvm", "aarch64-unknown-linux-musl",
  "x86_64-apple-darwin", "x86_64-pc-windows-gnullvm", "x86_64-unknown-linux-musl"]);
const bridge = JSON.parse(Buffer.from(JSON.parse(manifest.bridge).manifest, "base64"));
assert.equal(bridge.version, bridgeVersion);
for (const pack of [...Object.values(manifest.packs), bridge.pack]) {
  const served = Buffer.from(await (await fetch(pack.url)).arrayBuffer());
  assert.equal(crypto.createHash("sha256").update(served).digest("hex"), pack.sha256, pack.url);
}
console.log(`The feed's ${version}: a Rust release, ${Object.keys(manifest.packs).length} target packs and the ${bridge.version} bridge, all served.`);
EOF
    }
    check_box_release "$OLD"
    # (Not a beta, or not newer than the feed's: refused before anything is built.)
    if run build 9.1.0 2>"$test_dir/refused"; then die "a build that isn't a beta was taken."; fi
    grep -q "is a beta" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a build that isn't a beta wasn't refused as such."; }
    # (Not newer than the feed's: refused before anything is built.)
    if run build "$OLD" 2>"$test_dir/refused"; then die "a build no newer than the feed's was taken."; fi
    grep -q "isn't newer" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a build no newer than the feed's wasn't refused as such."; }
    # The old one, as it was built, is the installed copy.
    mkdir "$test_dir/Applications"
    curl -fsS -o "$test_dir/old.dmg" "http://127.0.0.1:$PORT/Kuvo-$OLD.dmg"
    mkdir "$test_dir/mount"
    hdiutil attach -nobrowse -readonly -mountpoint "$test_dir/mount" "$test_dir/old.dmg" >/dev/null
    ditto "$test_dir/mount/Kuvo.app" "$test_dir/Applications/Kuvo.app"
    hdiutil detach "$test_dir/mount" >/dev/null
    # The next: its version found from the feed's.
    cp "$test_dir/root/feed/appcast.xml" "$test_dir/old-appcast.xml"
    run build
    feed="$test_dir/root/feed"
    echo "The feed:"
    cat "$feed/appcast.xml"
    grep -q "<sparkle:shortVersionString>$NEW<" "$feed/appcast.xml" || die "the feed doesn't offer $NEW."
    [ "$(grep -c '<item>' "$feed/appcast.xml")" = 1 ] || die "the feed holds more than its newest build."
    ! grep -q '<sparkle:channel>' "$feed/appcast.xml" || die "the feed's item is in a channel some copies don't read."
    [ ! -e "$feed/Kuvo-$OLD.dmg" ] && [ ! -e "$feed/box-$OLD.tar.gz" ] || die "the feed's folder kept more than its newest builds."
    [ -f "$feed/Kuvo-$NEW.dmg" ] && [ -f "$feed/box-$NEW.tar.gz" ] || die "the feed's folder has no $NEW."
    check_box_release "$NEW"
    # A publish interrupted between the two manifests must not rebuild the exposed box version.
    cp "$feed/appcast.xml" "$test_dir/new-appcast.xml"
    cp "$test_dir/old-appcast.xml" "$feed/appcast.xml"
    if run build "$NEW" 2>"$test_dir/refused"; then die "a published box version was rebuilt."; fi
    grep -q "isn't newer" "$test_dir/refused" || die "the newer box manifest did not prevent reuse of its version."
    mv "$test_dir/new-appcast.xml" "$feed/appcast.xml"
    check_box_release "$NEW"
    ls "$feed"

    INSTALLED="$test_dir/Applications/Kuvo.app"
    version_of() { plutil -extract CFBundleShortVersionString raw -o - "$1/Contents/Info.plist"; }
    [ "$(version_of "$INSTALLED")" = "$OLD" ] || die "the installed copy isn't $OLD."
    # Waits on the file system's word (no clock) for a line in a log or a version in a bundle.
    cat >"$test_dir/wait.py" <<'EOF'
import os, select, sys, time, plistlib
kind, path, wanted, limit = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])
def done():
    try:
        if kind == "log":
            return wanted in open(path, errors="replace").read()
        with open(os.path.join(path, "Kuvo.app/Contents/Info.plist"), "rb") as info:
            return plistlib.load(info).get("CFBundleShortVersionString") == wanted
    except OSError:
        return False
fd = os.open(path, os.O_RDONLY)
queue = select.kqueue()
event = select.kevent(fd, select.KQ_FILTER_VNODE, select.KQ_EV_ADD | select.KQ_EV_CLEAR, select.KQ_NOTE_WRITE | select.KQ_NOTE_EXTEND | select.KQ_NOTE_RENAME | select.KQ_NOTE_LINK)
end = time.monotonic() + limit
while not done():
    left = end - time.monotonic()
    if left <= 0:
        sys.exit(f"gave up after {limit:.0f}s waiting for {wanted}")
    queue.control([event], 1, min(left, 5))
EOF
    defaults write "$ID" SUAutomaticallyUpdate -bool YES
    : >"$test_dir/app.log"
    env -i HOME="$HOME" PATH="/usr/bin:/bin:/usr/sbin:/sbin" TMPDIR="${TMPDIR:-/tmp}" USER="${USER:-}" "$INSTALLED/Contents/MacOS/kuvo" >>"$test_dir/app.log" 2>&1 &
    APP_PID=$!
    echo "Opened the $OLD copy ($APP_PID), reading the private feed."
    python3 -I "$test_dir/wait.py" log "$test_dir/app.log" "installs when Kuvo quits" 300 || { cat "$test_dir/app.log" >&2; exit 1; }
    cat "$test_dir/app.log"
    kill "$APP_PID"
    wait "$APP_PID" 2>/dev/null || true
    APP_PID=""
    echo "Quit the $OLD copy; Sparkle installs $NEW."
    python3 -I "$test_dir/wait.py" version "$test_dir/Applications" "$NEW" 180 || die "the copy is still $(version_of "$INSTALLED")."
    codesign --verify --deep --strict "$INSTALLED"
    ./scripts/check-desktop-app.sh "$INSTALLED"
    grep -q "GET /appcast.xml" "$test_dir/server.log" && grep -q "GET /Kuvo-$NEW.dmg" "$test_dir/server.log" ||
        die "the copy didn't read the feed and its disk image from the login agent's server."
    # After 0.8.0: a build in the live feeds alone. Copies before 0.8.0 still read $NEW, whose image
    # and packs stay; its app names both feeds.
    cp "$feed/appcast.xml" "$test_dir/frozen-appcast.xml"
    cp "$feed/boxes.json" "$test_dir/frozen-boxes.json"
    run build "$AFTER"
    cmp -s "$feed/appcast.xml" "$test_dir/frozen-appcast.xml" && cmp -s "$feed/boxes.json" "$test_dir/frozen-boxes.json" ||
        die "a build after 0.8.0 changed the feed every earlier copy reads."
    grep -q "<sparkle:shortVersionString>$AFTER<" "$feed/appcast-current.xml" || die "the live feed doesn't offer $AFTER."
    [ -f "$feed/Kuvo-$NEW.dmg" ] && [ -f "$feed/box-$NEW.tar.gz" ] || die "the build appcast.xml still offers ($NEW) went from the feed's folder."
    check_box_release "$NEW"
    check_box_release "$AFTER" boxes-current.json
    "$NODE" -e 'const m = JSON.parse(Buffer.from(JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).manifest, "base64")); process.exit(m.kuvo === "box/2" && m.requires === "0.8.0" ? 0 : 1)' "$test_dir/boxes.json" ||
        die "$AFTER isn't signed box/2, requiring 0.8.0."
    curl -fsS -o "$test_dir/after.dmg" "http://127.0.0.1:$PORT/Kuvo-$AFTER.dmg"
    hdiutil attach -nobrowse -readonly -mountpoint "$test_dir/mount" "$test_dir/after.dmg" >/dev/null
    feeds=$(plutil -extract SUFeedURL raw -o - "$test_dir/mount/Kuvo.app/Contents/Info.plist") || feeds=none
    live=$(plutil -extract KuvoCurrentFeedURL raw -o - "$test_dir/mount/Kuvo.app/Contents/Info.plist") || live=none
    hdiutil detach "$test_dir/mount" >/dev/null
    [ "$feeds" = "http://127.0.0.1:$PORT/appcast.xml" ] && [ "$live" = "http://127.0.0.1:$PORT/appcast-current.xml" ] ||
        die "$AFTER's app reads $feeds and $live, not appcast.xml with the live appcast-current.xml beside it."
    run uninstall --key >/dev/null
    [ ! -e "$test_dir/root" ] && ! security find-generic-password -s "$KEY_SERVICE" -a "$KEY_ACCOUNT" "$test_dir/test.keychain-db" >/dev/null 2>&1 ||
        die "uninstall left the folder or the key."
    echo "Updated: the $OLD copy found $NEW in the private feed, checked it with the feed's key, and installed it over itself; $AFTER went in the live feeds alone; uninstall took the folder and the key."
}

case "${1:-}" in
    setup) setup ;;
    build) shift; [ $# -le 1 ] || die "build takes one version at most."; build "$@" ;;
    status) status ;;
    prune) [ -d "$FEED_DIR" ] || die "no private feed here yet: scripts/private-feed.sh setup first."; prune ;;
    uninstall) shift; [ $# -eq 0 ] || [ "$1" = --key ] || die "uninstall takes --key at most."; uninstall "$@" ;;
    dry-run)
        [ -z "$TEST" ] || die "dry-run runs on its own."
        dry_run
        ;;
    *) awk 'NR > 1 && /^set -eu/ { exit } NR > 1' "$0" >&2; exit 2 ;;
esac
