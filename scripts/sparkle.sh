#!/bin/sh
# Prints the folder of Sparkle's release as this checkout pins it: Sparkle.framework, which the
# desktop app carries to update itself (scripts/build-desktop-app.sh), and its tools in bin/
# (sign_update for the feed, scripts/appcast.sh).
#   scripts/sparkle.sh            downloads it the first time, checked against its SHA-256, into
#                                 build/sparkle/<version> (git ignores build/), and prints that.
#                                 A copy that's there is taken only while every file in it is as it
#                                 was unpacked, its permissions too, and fetched again otherwise
# The version is the one Kuvo Code 0.7 shipped with (its Package.resolved), so 0.7's copies and
# the desktop app read the same feed the same way. A new version is its own commit: VERSION and
# SHA256 together, from the release's Sparkle-<version>.tar.xz.
set -eu
umask 022
cd "$(dirname "$0")/.."

VERSION=2.10.0
SHA256=c2bf58aa8387266ac179357b1415d6f2635f044da8be41042af32425dae6da0c
URL="https://github.com/sparkle-project/Sparkle/releases/download/$VERSION/Sparkle-$VERSION.tar.xz"
FOLDER="$PWD/build/sparkle/$VERSION"

RECORD="$FOLDER.unpacked"

# One at a time: two that find no good copy would each put theirs in the other's way.
mkdir -p build/sparkle
[ "${KUVO_SPARKLE_TURN:-}" = held ] || KUVO_SPARKLE_TURN=held exec lockf -k build/sparkle/lock "$PWD/scripts/sparkle.sh"

# What a copy is: the release it came from, and each file's kind, permissions and content.
describe() {
    echo "$SHA256"
    (cd "$1" && find . -print0 | xargs -0 stat -f '%N %HT %Lp %Y' && find . -type f -print0 | xargs -0 shasum -a 256) | LC_ALL=C sort
}

if [ -f "$RECORD" ] && [ -d "$FOLDER" ]; then
    if [ "$(describe "$FOLDER")" = "$(cat "$RECORD")" ]; then
        echo "$FOLDER"
        exit 0
    fi
    echo "The Sparkle $VERSION kept here isn't as it was unpacked: getting it again." >&2
fi
temporary=${TMPDIR:-/tmp}
work=$(mktemp -d "${temporary%/}/kuvo-sparkle.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 2 -o "$work/sparkle.tar.xz" "$URL" >&2 || { echo "Sparkle $VERSION couldn't be downloaded from $URL." >&2; exit 1; }
actual=$(shasum -a 256 "$work/sparkle.tar.xz" | cut -d ' ' -f 1)
if [ "$actual" != "$SHA256" ]; then
    echo "Sparkle $VERSION's download isn't the one pinned (SHA-256 $actual, not $SHA256)." >&2
    exit 1
fi
mkdir "$work/unpacked"
tar -xJf "$work/sparkle.tar.xz" -C "$work/unpacked"
test -d "$work/unpacked/Sparkle.framework" && test -x "$work/unpacked/bin/sign_update" || { echo "Sparkle $VERSION's download has no Sparkle.framework or bin/sign_update." >&2; exit 1; }
# (What people get: readable by everyone, writable by its owner only, whatever this shell's umask was.)
chmod -R u+rwX,go+rX,go-w "$work/unpacked"
# Whole or not at all: its record goes first and comes last.
rm -rf "$RECORD" "$FOLDER"
describe "$work/unpacked" >"$work/record"
mv "$work/unpacked" "$FOLDER"
mv "$work/record" "$RECORD"
echo "$FOLDER"
