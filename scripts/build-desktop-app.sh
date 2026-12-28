#!/bin/sh
# Builds the desktop app (gpui/) as a Mac app bundle, <OUT>/Kuvo.app, for trying on a Mac: the
# app's program, Kuvo's icon, and what it sets this Mac up from as it opens
# (gpui/kuvo_box/src/install.rs; protocol/PROTOCOL.md, "Installing this computer's box"):
#   Contents/MacOS/kuvo                    the app (cargo build --release -p kuvo)
#   Contents/MacOS/kuvo-keys               the one-time hand-over of Kuvo Code 0.7's Keychain items,
#                                          which only the box's move runs (scripts/build-helper.sh)
#   Contents/Resources/box-release/        the box's release (scripts/box-release.sh): boxes.json,
#                                          box-<version>-aarch64-apple-darwin.tar.gz with Kuvo Helper in it
#                                          (bin/Kuvo Helper.app), and kuvo-install beside them
#   Contents/Frameworks/Sparkle.framework  the app's updater, as 0.7 had it (scripts/sparkle.sh's
#                                          pinned release, trimmed as 0.7's was), with its feed and
#                                          key in Info.plist: SUFeedURL, SUPublicEDKey
# Signed inside out by scripts/sign-desktop-app.sh, ad hoc by default or using SIGN_IDENTITY.
# The disk image and private update feed are made by scripts/private-feed.sh.
#   scripts/build-desktop-app.sh
#   VERSION     the version to stamp (default 0.0.0: a local build); a beta's is like 0.8.0-beta.1.
#               A box takes the release an app carries only when it's newer than itself.
#   APP_ID      the bundle ID (default run.kuvo.code.dev, a build's to try). A copy like it, or of
#               another ID of its own (run.kuvo.code.trial1), has its helper and kuvo-keys named
#               after it too, and installs only into a root it's given (KUVO_DEMO_MACHINE_ROOT=<a
#               folder's name>). Kuvo's own, run.kuvo.code, is only for RELEASE or PRIVATE_FEED: such
#               a bundle installs into the real ~/.kuvo-code when it's opened, macOS may open it for
#               anything that asks for Kuvo by its ID, and what a Mac allowed the released Kuvo Helper
#               is kept by that ID (docs/architecture/mac-permissions.md).
#   OUT         where the bundle goes (default build)
#   ZIP         1: <OUT>/Kuvo-<version>.zip too, to carry it to another Mac or account as it is
#   KUVO_BOX_SIGNING_KEY   the box releases' key (PEM). Without it, the release is signed with a
#               key made for this build and kept nowhere: the app installs and moves from it all
#               the same (the installer doesn't check it: a Mac's app seals the folder), but a box
#               that's there already won't take it as an update.
#   BOX_URL     where the pack is published (default: this version's GitHub release)
#   RUST_PROGRAMS  a folder of the Rust box's programs, one folder per target as scripts/rust-release.sh
#               stages them (rust-program-<target>/kuvo-box; Windows's kuvo-box.exe with
#               kuvo-starter.exe and libunwind.dll), for all six targets. The signed boxes.json
#               names every pack at BOX_URL's folder. The app carries the Apple silicon pack
#               and its installer. A private build also leaves all packs in OUT/feed-packs.
#   TYPESCRIPT_BRIDGE  with RUST_PROGRAMS: a folder with the signed TypeScript bridge release
#               (its boxes.json and its pack), named in boxes.json. The pack stays in
#               OUT/feed-packs for older computers to download.
#   FEED_URL, UPDATE_PUBLIC_KEY   a feed of its own and the EdDSA key its updates are signed with,
#               both, for a copy of its own (APP_ID not run.kuvo.code): a test's
#               (scripts/try-desktop-update.sh), never the real app's.
#   RELEASE    1: Kuvo itself for a release (scripts/release.sh): it reads its channel's feed on
#               GitHub with Kuvo's own key, and is signed ad hoc until the release's signing step.
#   PRIVATE_FEED 1: the user's own Kuvo (run.kuvo.code) before the first release with a feed,
#               reading a private feed of its own (scripts/private-feed.sh, the only one to ask):
#               FEED_URL (https) and UPDATE_PUBLIC_KEY, never the real ones, and SIGN_IDENTITY, the
#               identity every release is signed with, for the helper, kuvo-keys and the app.
#               For a copy of its own (private-feed.sh dry-run), any FEED_URL, and ad hoc or not.
#   BUN, NODE   as scripts/box-release.sh takes them
#   MIN_SYSTEM  the oldest macOS it runs on (default 26.0)
# Needs Xcode (the helper, the icon), Rust as gpui/README.md sets it up, Bun and Node.
# Run directly. Cargo and packaging take separate turns. The finished bundle
# is checked by scripts/check-desktop-app.sh without being run.
set -eu
# Keep the key local before the first child (even dirname). Unset the
# local name first so an exported variable cannot keep its export flag.
unset BOX_KEY BOX_SIGNING_KEY
BOX_SIGNING_KEY="${KUVO_BOX_SIGNING_KEY:-}"
unset KUVO_BOX_SIGNING_KEY
umask 022
cd "$(dirname "$0")/.."

if [ $# -ne 0 ]; then
    awk 'NR > 1 && /^set -eu/ { exit } NR > 1' "$0" >&2
    exit 2
fi
if [ -n "${BOX_RELEASE:-}" ] || [ "${FEED:-}" = 1 ]; then
    echo "Prepacked and public-feed builds are retired; use scripts/private-feed.sh for releases." >&2
    exit 2
fi
IDENTITY="${SIGN_IDENTITY:--}"
APP_ID="${APP_ID:-run.kuvo.code.dev}"
if [ "${PRIVATE_FEED:-}" = 1 ]; then
    if [ "$IDENTITY" = "-" ] && [ "$APP_ID" = run.kuvo.code ]; then
        echo "A private feed's build of Kuvo itself is signed with a real identity: SIGN_IDENTITY (scripts/private-feed.sh)." >&2
        exit 2
    fi
elif [ "$IDENTITY" != "-" ]; then
    echo "Signing with a real identity is only for the private feed (scripts/private-feed.sh)." >&2
    exit 2
fi
[ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || { echo "The desktop app's bundle is built on a Mac with Apple silicon." >&2; exit 1; }
VERSION="${VERSION:-0.0.0}"
BUILD=$(./scripts/build-version.sh "$VERSION")
case "$APP_ID" in
    *[!A-Za-z0-9.-]* | "" | .* | *.box) echo "Not a bundle ID for Kuvo: $APP_ID" >&2; exit 2 ;;
esac
# Updates: Sparkle reads its channel's feed on GitHub and installs only updates signed with the
# private half of this key, the one every Kuvo app shares (0.7 read the release feed with the same
# key, so it updates into this app). A release reads the newest release's feed; a beta (VERSION like
# 0.8.0-beta.N) the fixed beta tag's, since GitHub's latest skips prereleases (the keeper's rule
# too: public_feed in box/crates/kuvo_keeper/src/updater.rs).
# 0.7.x and beta.1 always read Latest. Until 0.8.0, publishing also merges each beta into
# v0.7.2's appcast.xml alongside its stable item for those Macs.
# From 0.8.0 on, a build also names the live feed beside it (appcast-current.xml, KuvoCurrentFeedURL):
# appcast.xml stays 0.8.0's for good, so every app before it updates to 0.8.0 first, and Sparkle reads
# the live one only once Kuvo on its Mac says it runs 0.8.0, confirmed and moved (gpui updates/sparkle.rs;
# docs/releases.md, "Two feeds"). scripts/check-desktop-app.sh reads these lines.
REAL_FEED_URL="https://github.com/serhatandic/kuvo/releases/latest/download/appcast.xml"
REAL_BETA_FEED_URL="https://github.com/serhatandic/kuvo/releases/download/beta/appcast.xml"
REAL_CURRENT_FEED_URL="https://github.com/serhatandic/kuvo/releases/latest/download/appcast-current.xml"
REAL_CURRENT_BETA_FEED_URL="https://github.com/serhatandic/kuvo/releases/download/beta/appcast-current.xml"
real_feed() { case "$1" in "$REAL_FEED_URL"|"$REAL_BETA_FEED_URL"|"$REAL_CURRENT_FEED_URL"|"$REAL_CURRENT_BETA_FEED_URL") return 0 ;; esac; return 1; }
REAL_UPDATE_PUBLIC_KEY="uG/YbzL4kf+DAYCiTTfK8ztEOBo96hkEAuKk9rw9BE4="
if [ "${PRIVATE_FEED:-}" = 1 ]; then
    # (The user's own copy, before the first release with a feed: its own feed and key, both.)
    # (A copy of its own takes this path too: scripts/private-feed.sh dry-run's, over http on 127.0.0.1.)
    if [ "$APP_ID" = run.kuvo.code ]; then
        case "${FEED_URL:-}" in https://?*) ;; *) echo "A private feed is read over https: FEED_URL." >&2; exit 2 ;; esac
    else
        [ -n "${FEED_URL:-}" ] || { echo "A private feed takes its address: FEED_URL." >&2; exit 2; }
    fi
    [ -n "${UPDATE_PUBLIC_KEY:-}" ] || { echo "A private feed takes the key its updates are signed with: UPDATE_PUBLIC_KEY." >&2; exit 2; }
    if [ "$UPDATE_PUBLIC_KEY" = "$REAL_UPDATE_PUBLIC_KEY" ] || real_feed "$FEED_URL" || real_feed "${CURRENT_FEED_URL:-}"; then
        echo "A private feed is never Kuvo's own feed or key." >&2
        exit 2
    fi
elif [ "${RELEASE:-}" = 1 ]; then
    # (Kuvo itself for a release, scripts/release.sh's: its channel's feed and Kuvo's own
    # key. Signed ad hoc here: the release's signing step signs it again with the Developer ID.)
    if [ "$APP_ID" != run.kuvo.code ] || [ -n "${FEED_URL:-}" ] || [ -n "${CURRENT_FEED_URL:-}" ] || [ -n "${UPDATE_PUBLIC_KEY:-}" ]; then
        echo "A release's build is Kuvo itself (run.kuvo.code), reading its own feed: no FEED_URL or UPDATE_PUBLIC_KEY." >&2
        exit 2
    fi
    LANE=$("${NODE:-node}" scripts/release-lanes.mjs lane "$VERSION") || { echo "$VERSION isn't a release's version." >&2; exit 2; }
    case "$VERSION" in *-beta.*) FEED_URL=$REAL_BETA_FEED_URL; CURRENT_FEED_URL=$REAL_CURRENT_BETA_FEED_URL ;; *) FEED_URL=$REAL_FEED_URL; CURRENT_FEED_URL=$REAL_CURRENT_FEED_URL ;; esac
    [ "$LANE" != before ] || CURRENT_FEED_URL=""
    UPDATE_PUBLIC_KEY=$REAL_UPDATE_PUBLIC_KEY
elif [ "$APP_ID" = run.kuvo.code ]; then
    echo "Only a release is built as Kuvo itself ($APP_ID): leave APP_ID out for a build to try." >&2
    exit 2
else
    if { [ -n "${FEED_URL:-}" ] && [ -z "${UPDATE_PUBLIC_KEY:-}" ]; } || { [ -z "${FEED_URL:-}" ] && [ -n "${UPDATE_PUBLIC_KEY:-}" ]; }; then
        echo "A copy's feed takes both FEED_URL and UPDATE_PUBLIC_KEY." >&2
        exit 2
    fi
    if [ "${UPDATE_PUBLIC_KEY:-}" = "$REAL_UPDATE_PUBLIC_KEY" ] || real_feed "${FEED_URL:-}" || real_feed "${CURRENT_FEED_URL:-}"; then
        echo "A copy of its own never reads Kuvo's own feed or trusts its key: they'd offer it the real app." >&2
        exit 2
    fi
fi
FEED_URL="${FEED_URL:-}"
# (A private feed's live one, beside its appcast.xml: scripts/private-feed.sh names it from 0.8.0 on.)
CURRENT_FEED_URL="${CURRENT_FEED_URL:-}"
[ -z "$CURRENT_FEED_URL" ] || [ -n "$FEED_URL" ] || { echo "A live feed (CURRENT_FEED_URL) goes with a feed (FEED_URL)." >&2; exit 2; }
UPDATE_PUBLIC_KEY="${UPDATE_PUBLIC_KEY:-}"
RUST_TARGETS="aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm"
[ -n "${RUST_PROGRAMS:-}" ] || { echo "Provide RUST_PROGRAMS from scripts/rust-release.sh." >&2; exit 2; }
if [ -n "${RUST_PROGRAMS:-}" ]; then
    RUST_PROGRAMS=$(cd "$RUST_PROGRAMS" && pwd -P)
    for target in $RUST_TARGETS; do
        case "$target" in *-windows-*) names="kuvo-box.exe kuvo-keeper.exe kuvo-starter.exe libunwind.dll" ;; *) names="kuvo-box kuvo-keeper" ;; esac
        for name in $names; do
            test -s "$RUST_PROGRAMS/rust-program-$target/$name" || { echo "RUST_PROGRAMS has no rust-program-$target/$name." >&2; exit 2; }
        done
    done
fi
# COMPAT(2027-03-11): Accept the signed transition pack until no supported returning release needs it.
if [ -n "${TYPESCRIPT_BRIDGE:-}" ]; then
    [ -n "${RUST_PROGRAMS:-}" ] || { echo "TYPESCRIPT_BRIDGE goes with RUST_PROGRAMS." >&2; exit 2; }
    TYPESCRIPT_BRIDGE=$(cd "$TYPESCRIPT_BRIDGE" && pwd -P)
    test -f "$TYPESCRIPT_BRIDGE/boxes.json" || { echo "TYPESCRIPT_BRIDGE has no boxes.json." >&2; exit 2; }
fi
MIN_SYSTEM="${MIN_SYSTEM:-26.0}"
NODE="${NODE:-node}"
OUT_GIVEN="${OUT:-build}"
mkdir -p "$OUT_GIVEN"
OUT=$(cd "$OUT_GIVEN" && pwd -P)
BOX_URL="${BOX_URL:-https://github.com/serhatandic/kuvo/releases/download/v$VERSION/box-$VERSION.tar.gz}"

# Rust where gpui/README.md keeps it, when it isn't on the PATH already.
if ! command -v cargo >/dev/null 2>&1; then
    export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.kuvo-code/tools/rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.kuvo-code/tools/cargo}"
    PATH="$CARGO_HOME/bin:$PATH"
    command -v cargo >/dev/null 2>&1 || { echo "scripts/build-desktop-app.sh needs Rust: gpui/README.md, Setting up." >&2; exit 1; }
fi
command -v "$NODE" >/dev/null 2>&1 || { echo "scripts/build-desktop-app.sh needs Node: install it, or name one with NODE=." >&2; exit 1; }

temporary=${TMPDIR:-/tmp}
work=$(mktemp -d "${temporary%/}/kuvo-desktop-app.XXXXXXXX")
work=$(cd "$work" && pwd -P)
trap 'rm -rf "$work"' EXIT

# Snapshot the versioned executable while still holding the Rust slot, before another build
# can replace it. Ask Cargo where it built, including when the caller sets a target directory.
(
    cd gpui
    # shellcheck disable=SC2016 # Expand arguments inside the locked shell.
    KUVO_APP_VERSION="$VERSION" ../scripts/heavy.sh rust sh -ec '
        ../scripts/sccache-server.sh
        cargo build --release --locked -p kuvo --bin kuvo
        target=$(cargo metadata --format-version 1 --no-deps --locked | "$1" -e "$3")
        test -x "$target/release/kuvo" || { echo "No kuvo at $target/release/kuvo" >&2; exit 1; }
        cp "$target/release/kuvo" "$2"
    ' sh "$NODE" "$work/kuvo" 'process.stdout.write(JSON.parse(require("node:fs").readFileSync(0, "utf8")).target_directory)'
)

# Release the writer before queueing for the entire bundle, including its
# download, signing and checks. Pass the key on a pipe, never in argv or env.
export APP_ID BOX_URL BUILD CURRENT_FEED_URL FEED_URL IDENTITY MIN_SYSTEM NODE OUT
export RUST_PROGRAMS RUST_TARGETS UPDATE_PUBLIC_KEY VERSION
printf '%s' "$BOX_SIGNING_KEY" | ./scripts/heavy.sh mac-build /bin/sh scripts/assemble-desktop-app.sh "$work" 3<&0 </dev/null
