#!/bin/bash
# One release of Kuvo for every system, from one commit: built here and on the Windows PC, signed in
# your own Terminal, checked whole, and published on GitHub. docs/releases.md says the order.
#
#   scripts/release.sh ship <version> [--stable] [--target <full public commit>]
#       preflight, build, sign, package, check and publish, with no question on the way: it says its plan and
#       goes on, or stops with the reason. A stable release is published only with --stable in the command.
#       For a rehearsal use ship <version> --test <keys> --trial <local gh folder>.
#   scripts/release.sh build <version>
#       from this checkout's HEAD, with no changes: the box's six programs and beside them the Mac
#       app's, the box's packs, the Mac app, then (once signed) KuvoSetup for x64 and ARM64 and the Linux files, built on the PC;
#       then (once signed again) all of it checked and staged in ~/.kuvo-code-build/releases/<version>/release,
#       with files.txt (each file's SHA-256 and size). Where it needs a signature it asks for one
#       (~/.kuvo-code-build/releases/sign-request names the command) and waits. Run again after an
#       interruption, it goes on where it was. On any mismatch nothing is staged, and it says which.
#   scripts/release.sh sign <version>
#       in your own Terminal (Developer ID, notarization credentials and the release key in the
#       login Keychain): signs what the build waits for, and prints what it did.
#   scripts/release.sh publish <version> [--stable] [--target <public commit>] [--dry-run]
#       --target takes a full public SHA with the build commit’s exact tree.
#       in your own Terminal (gh signed in, the release key): the GitHub release v<version> (a prerelease for
#       a beta; for 0.8.0 and a stable release after it, the latest release), its files checked by GitHub's own
#       record of them, and only once it's whole published; then on the `beta` tag the installers, the feeds and
#       install.ps1 and install.sh. Until 0.8.0 it also refreshes v0.7.2's shared Sparkle feed on Latest.
#       Whether people get every file yet is asked last, when nothing is left to change.
#       Which feeds, under which names, is scripts/release-lanes.mjs's: after 0.8.0,
#       appcast.xml and boxes.json are 0.8.0's for good (pinned in scripts/release-gateway.json), put on each
#       release again, and its own are appcast-current.xml and boxes-current.json (signed as published now).
#       --dry-run says what it would do, and does nothing. Run again after a failure, it goes on where it was.
#       (--test <folder> --trial <folder>: a test release, published to a stand-in for GitHub on this computer,
#       whose folder holds the gh it's run with.)
#   scripts/release.sh check <version> [--from <address>]
#       the published release, from its links, as a computer sees it.
#   scripts/release.sh image <version>
#       the image rented computers start from, made again from that published release (scripts/release-image.sh).
#       Ship and publish end with it; where it can't be made, the release is as published as ever.
#       With --clear at the end it makes none, and only deletes what an earlier one left at Boat.
#   scripts/release.sh status <version>
#
# A test release: the same steps with --test <folder> (after the version), whose keys stand in for every
# real one: a test release key, a test key for the Mac's feed, no Developer ID or notarization. It's staged
# in ~/.kuvo-code-build/test-releases/<version>, at the folder's address (a web server of a test's own), and
# signs itself where the build waits. Nothing makes one publishable: publish takes only releases/, signed
# with Kuvo's own keys, at GitHub's addresses.
#   scripts/release.sh test-keys <folder> <address>        makes a test folder (http://127.0.0.1:<port>)
#   scripts/release.sh site <version> --test <folder> <site>   lays a test release out in <site> as GitHub
#                                                          would serve it after publish
#
#   BUILD_HOME     absolute path to developer files (default ~/.kuvo-code-build)
# COMPAT(2027-03-11): Use the stored signed transition pack until no supported returning release needs it.
#   BRIDGE         the stored signed TypeScript bridge (default: the newest in BUILD_HOME/rust-release/*/bridge)
#   KUVO_WIN_HOST, KUVO_WIN_KEY   the PC the Windows and Linux apps are built on (scripts/build-desktop-pc.sh)
#   SIGN_IDENTITY  the Developer ID's SHA-1 (default: the one "Developer ID Application" in the Keychain)
set -euo pipefail
umask 022
export COPYFILE_DISABLE=1
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd "$here/.." && pwd -P)
cd "$root"
PATH="/opt/homebrew/bin:$PATH"
# (Rust as the box's toolchain file pins it, where no cargo is on the PATH.)
command -v cargo >/dev/null 2>&1 ||
    PATH="$HOME/.rustup/toolchains/$(sed -n 's/^channel = "\(.*\)"/\1/p' box/rust-toolchain.toml)-aarch64-apple-darwin/bin:$PATH"
BUILD_HOME="${BUILD_HOME:-$HOME/.kuvo-code-build}"
GITHUB=https://github.com/serhatandic/kuvo/releases
REPO=serhatandic/kuvo
GH="${GH:-gh}"
NOTARY_PROFILE=kuvo-notary
BOX_KEY_SERVICE="Kuvo Code box signing key"
TARGETS="aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm"
PC_TARGETS="windows-x64 windows-arm64 linux-x64 linux-arm64"

say() { printf '%s\n' "$*"; }
die() { printf 'release: %s\n' "$*" >&2; exit 1; }
usage() { awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0" >&2; exit 2; }
case "$BUILD_HOME" in /*) ;; *) die "BUILD_HOME must be an absolute path." ;; esac
pack_target() { case "$1" in windows-x64) echo x86_64-pc-windows-gnullvm ;; windows-arm64) echo aarch64-pc-windows-gnullvm ;; linux-x64) echo x86_64-unknown-linux-musl ;; linux-arm64) echo aarch64-unknown-linux-musl ;; esac; }
json() { node -e 'const v = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"))[process.argv[2]]; process.stdout.write(v === undefined ? "" : String(v))' "$@"; }
# A clone where the disk can (APFS), a copy where not.
copy() { cp -c "$1" "$2" 2>/dev/null || cp "$1" "$2"; }
lanes() { node scripts/release-lanes.mjs "$@"; }

# --- Which release, and where -------------------------------------------------------------------

# Sets VERSION, TEST (the test folder, or empty), R (the release's folder), ADDRESS.
release_of() {
    VERSION=$1
    shift
    TEST=""
    if [[ "${1:-}" == --test ]]; then
        [[ $# -ge 2 ]] || usage
        [[ -f "$2/test-keys" ]] || die "$2 isn't a test folder: scripts/release.sh test-keys makes one."
        TEST=$(cd "$2" && pwd -P)
        shift 2
    fi
    REST=("$@")
    [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$ ]] || die "a release's version is a beta, like 0.8.0-beta.63, or a release from 0.8.0 on: $VERSION"
    LANE=$(lanes lane "$VERSION") || exit 1
    [[ "$VERSION" == *-beta.* || "$LANE" != before ]] || die "only betas come before 0.8.0: $VERSION"
    if [[ -n "$TEST" ]]; then
        unset KUVO_WIN_CERT_SHA1
        R="$BUILD_HOME/test-releases/$VERSION"
        ADDRESS=$(cat "$TEST/address")
        # (A test release's 0.8.0 is pinned in its own folder, once it's laid out or published.)
        export RELEASE_GATEWAY="$TEST/release-gateway.json"
    else
        R="$BUILD_HOME/releases/$VERSION"
        ADDRESS=$GITHUB
    fi
}

source "$here/release-preflight.sh"
source "$here/release-image.sh"

# --- Keys ---------------------------------------------------------------------------------------

# The release key (PEM), on standard output: the test folder's, or the login Keychain's, whose public half
# has to be the one every computer pins.
release_key() {
    if [[ -n "$TEST" ]]; then cat "$TEST/release.pem"; return; fi
    security find-generic-password -s "$BOX_KEY_SERVICE" -a kuvo-box -w | base64 -d
}
check_release_key() {
    # (The one every computer pins, as the box's source has it; a test's own.)
    local want
    want=$(sed -n 's/.*RELEASE_UPDATE_KEY: &str = "\(.*\)";/\1/p' box/crates/kuvo_keeper/src/manifest.rs)
    [[ -z "$TEST" ]] || want=$(json "$TEST/keys.json" release)
    [[ -n "$want" ]] || die "the pinned release key couldn't be read."
    release_key 2>/dev/null | node -e '
const crypto = require("node:crypto");
const key = crypto.createPrivateKey(require("node:fs").readFileSync(0));
const pub = crypto.createPublicKey(key);
if (pub.asymmetricKeyType !== "ed25519" || !Buffer.from(pub.export({format:"jwk"}).x, "base64url").equals(Buffer.from(process.argv[1], "base64"))) process.exit(1);
crypto.sign(null, Buffer.from("release preflight"), key);' "$want" 2>/dev/null ||
        die "Can't use the pinned release key. Check ${TEST:-the login Keychain entry $BOX_KEY_SERVICE (kuvo-box)}."
}
identity() {
    if [[ -n "$TEST" ]]; then echo -; return; fi
    local found
    found=$(security find-identity -v -p codesigning | sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Developer ID Application: .*/\1/p') || die "Can't read Developer ID identities from the Keychain."
    if [[ -n "${SIGN_IDENTITY:-}" ]]; then
        found=$(grep -ixF -- "$SIGN_IDENTITY" <<< "$found") || die "SIGN_IDENTITY isn't a valid Developer ID Application identity."
    fi
    [[ $(printf '%s\n' "$found" | grep -c .) == 1 ]] || die "not one Developer ID Application in the Keychain (name it with SIGN_IDENTITY): $found"
    echo "$found"
}
notarize() {
    [[ -z "$TEST" ]] || { say "  (test: not notarized)"; return; }
    local file=$1 result
    notary_credentials
    result=$(xcrun notarytool submit "$file" "${NOTARY_ARGS[@]}" --wait --output-format json </dev/null) || die "notarytool couldn't submit $(basename "$file")."
    node -e 'const r = JSON.parse(process.argv[1]); console.log(`  notarized ${process.argv[2]}: ${r.status} (${r.id})`); if (r.status !== "Accepted") process.exit(1)' "$result" "$(basename "$file")" ||
        die "$(basename "$file") wasn't notarized: xcrun notarytool log <id> with the same credentials says why."
}

# --- The build ----------------------------------------------------------------------------------

# A step done is never done again: its mark is in done/. Each says how long it took.
step() {
    local name=$1 began
    shift
    if [[ -e "$R/done/$name" ]]; then say "✓ $name (done before)"; return; fi
    phase "$name"
    began=$(date +%s)
    "$@"
    printf '%s %s\n' "$(date -u +%FT%TZ)" "$(( $(date +%s) - began ))s" > "$R/done/$name"
    printf '%-22s %6ss\n' "$name" "$(( $(date +%s) - began ))" >> "$R/times"
    say "✓ $name ($(( $(date +%s) - began ))s)"
}

# Whether this checkout may go on with a release built from commit $1: it's that commit, or a later one that
# changed only the release's own scripts and docs (a fix to a check needn't build hours again). What's built
# is $1's either way, and carries $1.
goes_on_from() {
    local built=$1 head changed
    head=$(git rev-parse HEAD)
    [[ "$head" != "$built" ]] || return 0
    git merge-base --is-ancestor "$built" "$head" 2>/dev/null || return 1
    changed=$(git diff --name-only "$built" "$head" | grep -v -E '^(scripts/release\.sh|scripts/rust-release\.sh|scripts/marketplace-pin\.sh|scripts/(stamp|linked)-programs\.py|scripts/(rustc-in-turn|sccache-server)\.sh|scripts/rustc-turns\.py|scripts/release-check\.mjs|scripts/test_[a-z_]+\.py|scripts/check-desktop-app\.sh|scripts/desktop-pc/(check-wsl\.sh|check-install\.sh|test-install\.ps1)|docs/.*)$' || true)
    [[ -z "$changed" ]] || return 1
    say "Going on with the release scripts of $head; what's built is $built's."
}

# A build from this checkout's files (the Mac app, the packs) is the commit's only while the checkout is: checked
# before and after each.
same_checkout() {
    [[ -z "$(git status --porcelain --untracked-files=no)" ]] && goes_on_from "$COMMIT" >/dev/null 2>&1 ||
        die "this checkout changed while $1 was built: it's no longer $COMMIT's. Put it back, and build again."
}

start() {
    [[ -z "$(git status --porcelain --untracked-files=no)" ]] || die "this checkout has changes not committed: a release is built from one commit."
    node scripts/release-notes.mjs check "$VERSION" || die "what's new in $VERSION isn't ready (above): docs/releases.md says how to write it."
    COMMIT=$(git rev-parse HEAD)
    mkdir -p "$R/done" "$R/tmp"
    if [[ -f "$R/meta.json" ]]; then
        goes_on_from "$(json "$R/meta.json" commit)" ||
            die "$R was started from $(json "$R/meta.json" commit), and this checkout ($COMMIT) changed more than the release scripts since: go on from that commit, or delete the folder to start again."
        COMMIT=$(json "$R/meta.json" commit)
    else
        local bridge=${BRIDGE:-$(ls -d "$BUILD_HOME"/rust-release/*/bridge 2>/dev/null | sort -V | tail -n 1)}
        [[ -n "$bridge" && -f "$bridge/boxes.json" ]] || die "no stored signed bridge: give BRIDGE (a folder with its boxes.json and pack)."
        node - "$R/meta.json" "$VERSION" "$COMMIT" "$ADDRESS" "$(cd "$bridge" && pwd -P)" "${TEST:+$TEST/keys.json}" <<'EOF'
const fs = require("node:fs");
const [file, version, commit, address, bridge, keys] = process.argv.slice(2);
const test = Boolean(keys);
fs.writeFileSync(file, JSON.stringify({ version, commit, address, bridge, test, appId: test ? "run.kuvo.code.releasetest" : "run.kuvo.code",
  ...(test ? { testKeys: JSON.parse(fs.readFileSync(keys, "utf8")) } : {}) }, null, 2) + "\n");
EOF
    fi
    APP_ID=$(json "$R/meta.json" appId)
    export TMPDIR="$R/tmp"
}

# What a release takes ready-made from this Mac, looked at before the long compiles and not after them:
# Sparkle (scripts/sparkle.sh gets it again if it isn't as it was unpacked) and the stored bridge.
check_kept() {
    local sparkle
    sparkle=$(./scripts/sparkle.sh) || die "Sparkle isn't ready for the Mac app (above)."
    python3 scripts/release-modes.py "$sparkle/Sparkle.framework" "$(json "$R/meta.json" bridge)"/box-*.tar.gz
}

# The six box programs, from scripts/rust-release.sh: checked there to be each system's and from the commit.
build_rust() {
    rm -rf "$R/rust"
    RELEASE_COMMIT="$COMMIT" OUT="$R/rust" ./scripts/rust-release.sh "$VERSION" "$(json "$R/meta.json" bridge)"
    ./scripts/rust-release.sh check "$R/rust/$VERSION/programs" "$COMMIT" "$VERSION"
}
programs() { echo "$R/rust/$VERSION/programs/rust-program-$1"; }

# The Mac app's program, compiled beside the six: it needs none of them. What it says goes to a log of its own.
build_mac_program() {
    same_checkout "the Mac app's program"
    rm -rf "$R/mac-program"
    mkdir "$R/mac-program"
    # (Few jobs: it has the whole time the six take.)
    KUVO_HEAVY_PRIORITY="${KUVO_HEAVY_PRIORITY:-high}" KUVO_HEAVY_LIMIT="${KUVO_HEAVY_LIMIT:-3h}" CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" VERSION="$VERSION" GITHUB_SHA="$COMMIT" \
        ./scripts/build-mac-program.sh "$R/mac-program/kuvo"
    same_checkout "the Mac app's program"
    mac_program_is_stamped "$R/mac-program/kuvo"
}
# Its commit and version are written in after it's compiled: one without them never ships.
mac_program_is_stamped() {
    python3 -I scripts/stamp-programs.py check "$COMMIT" "$VERSION" "$1" || die "the Mac app isn't $VERSION built from $COMMIT."
}

# Everything that's compiled on this Mac. A failure of the Mac app's program is said when it happens and again
# at the end, with its error; the six go on, since what they come to is kept. One of theirs ends both.
build_programs() {
    local log="$R/mac-program.log"
    # (Both take their turns with the large crates here, by this Mac's memory: scripts/rustc-in-turn.sh.)
    export KUVO_BIG_TURNS="$R/tmp/turns"
    mkdir -p "$KUVO_BIG_TURNS"
    if [[ -e "$R/done/mac-program" ]]; then
        step mac-program build_mac_program
    else
        say "→ mac-program, beside rust ($log)"
        # (A group of its own, so that all it started ends with the release: finish_release.)
        set -m
        (
            exec 3>&2 > "$log" 2>&1 < /dev/null
            trap '(($? == 0)) || mac_program_failed >&3' EXIT
            step mac-program build_mac_program
        ) &
        BESIDE=$!
        set +m
    fi
    step rust build_rust
    unset KUVO_BIG_TURNS
    [[ -n "$BESIDE" ]] || return 0
    PHASE=mac-program
    wait "$BESIDE" || { BESIDE=""; mac_program_failed >&2; exit 1; }
    BESIDE=""
    tail -n 1 "$log"
}
mac_program_failed() {
    say "The Mac app's program wasn't built. The end of $R/mac-program.log:"
    tail -n 40 "$R/mac-program.log"
}

# The Mac app, signed ad hoc for now, and Kuvo Helper out of it: signed with the Developer ID when the
# release is. (The release it carries here is replaced by the signed one then.)
build_mac() {
    same_checkout 'the Mac app'
    rm -rf "$R/mac"
    mkdir -p "$R/mac"
    local feed=()
    if [[ -n "$TEST" ]]; then
        # (As build-desktop-app.sh names the real one: from 0.8.0 on, the live feed.)
        local folder=download/beta appcast=appcast.xml
        [[ "$VERSION" == *-beta.* ]] || folder=latest/download
        [[ "$LANE" == before ]] || appcast="appcast-current.xml"
        feed=(FEED_URL="$ADDRESS/$folder/$appcast" UPDATE_PUBLIC_KEY="$(json "$TEST/keys.json" sparkle)")
    else
        feed=(RELEASE=1)
    fi
    env -u KUVO_BOX_SIGNING_KEY -u PRIVATE_FEED -u SIGN_IDENTITY "${feed[@]}" APP_ID="$APP_ID" VERSION="$VERSION" GITHUB_SHA="$COMMIT" \
        APP_PROGRAM="$R/mac-program/kuvo" MADE_PACKS="$R/packs" RUST_PROGRAMS="$R/rust/$VERSION/programs" OUT="$R/mac/build" BOX_URL="$ADDRESS/download/v$VERSION/box-$VERSION.tar.gz" \
        KUVO_HEAVY_LIMIT="${KUVO_HEAVY_LIMIT:-3h}" ./scripts/build-desktop-app.sh
    same_checkout 'the Mac app'
    mkdir "$R/mac/helper"
    tar -xzf "$R/mac/build/Kuvo.app/Contents/Resources/box-release/box-$VERSION-aarch64-apple-darwin.tar.gz" -C "$R/mac/helper" "./bin/Kuvo Helper.app"
    mac_program_is_stamped "$R/mac/build/Kuvo.app/Contents/MacOS/kuvo"
}

# The packs of the four systems that need no Mac signature: Linux's and Windows's. (The Mac's two are made
# in the Mac app's build, and again once their programs are signed: sign_box.)
build_packs() {
    local target program dir
    same_checkout 'the packs'
    for target in $TARGETS; do
        case "$target" in *-apple-darwin) continue ;; *-windows-*) program=kuvo-box.exe ;; *) program=kuvo-box ;; esac
        rm -rf "$R/packs/$target"
        dir=$(programs "$target")
        if [[ "$target" == *-windows-* && -n "${KUVO_WIN_CERT_SHA1:-}" ]]; then
            local work="$R/tmp/$target"
            mkdir -p "$work"
            cp "$dir"/{kuvo-box.exe,kuvo-keeper.exe,kuvo-starter.exe,libunwind.dll} "$work/"
            ./scripts/heavy.sh pc bash scripts/desktop-pc/sign-native.sh "$work"
            dir=$work
        fi
        ./scripts/box-release.sh --rust-pack "$target" "$dir/$program" "$VERSION" "$R/packs/$target" >/dev/null
    done
    same_checkout 'the packs'
    echo "${KUVO_WIN_CERT_SHA1:-unsigned}" > "$R/packs/windows-signing"
}

# What the build waits for: the signing step, run in your Terminal (or, for a test, here).
wait_for_signature() {
    local stage=$1
    [[ ! -e "$R/done/sign-$stage" ]] || return 0
    phase "sign-$stage"
    if [[ -n "$TEST" || "$SHIPPING" == 1 ]]; then
        "$here/release.sh" sign "$VERSION" ${TEST:+--test "$TEST"}
    else
        local request="$BUILD_HOME/releases/sign-request"
        rm -f "$R/sign-failed"
        printf "cd '%s' && scripts/release.sh sign %s\n" "$root" "$VERSION" > "$request.new"
        mv "$request.new" "$request"
        say "Waiting for the release to be signed ($stage). In your own Terminal:"
        say "  $(cat "$request")"
        until [[ -e "$R/done/sign-$stage" ]]; do
            [[ ! -e "$R/sign-failed" ]] || die "signing failed: $(cat "$R/sign-failed")"
            sleep 10
        done
    fi
    [[ -e "$R/done/sign-$stage" ]] || die "it wasn't signed ($stage)."
}

# The release each Windows and Linux app carries, as its system's installer takes it.
build_carried() {
    local target folder pack
    rm -rf "$R/carried"
    for target in x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
        folder="$R/carried/$target"
        pack="box-$VERSION-$target.tar.gz"
        mkdir -p "$folder"
        copy "$R/signed/carried/boxes.json" "$folder/boxes.json"
        copy "$R/signed/carried/$pack" "$folder/$pack"
        case "$target" in
            *-windows-*) tar -xzf "$folder/$pack" -C "$folder" --strip-components 2 ./bin/kuvo-box.exe ./bin/libunwind.dll ;;
            *) cp -p "$R/packs/$target/kuvo-install" "$R/packs/$target/kuvo-install-bin" "$folder/" ;;
        esac
    done
}

build_pc() {
    local target=$1
    [[ -n "${KUVO_WIN_HOST:-}" ]] || die "KUVO_WIN_HOST: the PC the Windows and Linux apps are built on."
    mkdir -p "$R/pc"
    # (A build that starts cold on the PC takes longer than its lane's usual hour.)
    KUVO_HEAVY_LIMIT="${KUVO_HEAVY_LIMIT:-3h}" ./scripts/build-desktop-pc.sh --commit "$COMMIT" --out "$R/pc" --box-release "$R/carried/$(pack_target "$target")" "$target" --generated "$R/generated"
    local pack
    pack="$R/pc/app-$VERSION-$(pack_target "$target").tar.gz"
    [[ -s "$pack" && "$(cat "$pack.built-from")" == "$COMMIT" ]] || die "$target: no app pack from $COMMIT."
}

check_pc() {
    step pc-checked ./scripts/heavy.sh pc bash scripts/desktop-pc/check-install.sh "$R/pc" "$VERSION" "$TEST"
}

build_install_sh() {
    # (To check them on the PC. The published install.sh names the Mac's app too, once that's signed: assemble.)
    ./scripts/linux-installer.py "$R/pc" --from "$ADDRESS/download/v$VERSION"
    ./scripts/windows-installer.py "$R/pc" --from "$ADDRESS/download/v$VERSION"
}

# The release: every file in release.partial, checked whole (scripts/release-check.mjs) and listed with
# its SHA-256, the Mac's disk image opened and checked; then, only then, renamed to release.
assemble() {
    local dir="$R/release.partial" name
    rm -rf "$dir"
    mkdir "$dir"
    copy "$R/signed/mac/Kuvo.dmg" "$dir/Kuvo.dmg"
    # (The feed and signed record under the names scripts/release-lanes.mjs gives them; 0.8.0's under both.)
    copy "$R/signed/mac/appcast.xml" "$dir/$(lanes staged "$VERSION" appcast)"
    for name in KuvoSetup-x64.exe KuvoSetup-arm64.exe Kuvo-linux-x86_64.tar.gz Kuvo-linux-aarch64.tar.gz; do copy "$R/pc/$name" "$dir/$name"; done
    for name in "$R"/pc/app-"$VERSION"-*.tar.gz "$R/signed/mac/app-$VERSION-aarch64-apple-darwin.zip"; do copy "$name" "$dir/$(basename "$name")"; done
    # (The scripts people install with name the very files beside them.)
    ./scripts/linux-installer.py "$dir" --from "$ADDRESS/download/v$VERSION" --mac "$dir/app-$VERSION-aarch64-apple-darwin.zip" ${TEST:+--unsigned-mac}
    ./scripts/windows-installer.py "$dir" --from "$ADDRESS/download/v$VERSION"
    copy "$R/signed/carried/box-$VERSION.tar.gz" "$dir/box-$VERSION.tar.gz"
    for name in $TARGETS; do copy "$R/signed/carried/box-$VERSION-$name.tar.gz" "$dir/box-$VERSION-$name.tar.gz"; done
    copy "$R/signed/bridge-pack.tar.gz" "$dir/$(bridge_pack_name)"
    copy "$R/signed/boxes.json" "$dir/$(lanes staged "$VERSION" boxes)"
    local of
    while read -r name of; do copy "$dir/$of" "$dir/$name"; done < <(lanes copies "$VERSION")
    node scripts/release-check.mjs list "$R" || die "nothing staged: the release isn't whole (above)."
    check_media "$dir" || die "nothing staged: check the release files above."
    rm -rf "$R/release"
    mv "$dir" "$R/release"
}

# Recheck even on resume. release-check.mjs compares both disk images, under the old and the new name, byte for byte.
check_media() {
    python3 scripts/release-modes.py "$1" "$1"/*.tar.gz "$1"/*.zip || return 1
    check_dmg "$1/Kuvo.dmg"
}

# The Mac app as people get it: in the disk image, its version, ID and commit, signed whole, carrying the
# release; a real one with the Developer ID, notarized and stapled.
check_dmg() {
    local dmg=$1 mount app bad=0
    mount=$(mktemp -d "$R/tmp/dmg.XXXXXXXX")
    python3 -I scripts/disk-image-in-time.py 180 "$dmg" hdiutil attach -nobrowse -readonly -owners on -mountpoint "$mount" "$dmg" >/dev/null ||
        { say "The disk image doesn't open." >&2; return 1; }
    python3 scripts/release-modes.py "$mount" || bad=1
    app="$mount/Kuvo.app"
    [[ "$(plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist")" == "$VERSION" ]] || { say "The Mac app isn't $VERSION." >&2; bad=1; }
    [[ "$(plutil -extract CFBundleIdentifier raw -o - "$app/Contents/Info.plist")" == "$APP_ID" ]] || { say "The Mac app isn't $APP_ID." >&2; bad=1; }
    (mac_program_is_stamped "$app/Contents/MacOS/kuvo") || bad=1
    cmp -s "$app/Contents/Resources/box-release/boxes.json" "$R/signed/carried/boxes.json" || { say "The Mac app doesn't carry the signed release." >&2; bad=1; }
    ./scripts/check-desktop-app.sh "$app" >/dev/null || bad=1
    if [[ -z "$TEST" ]]; then
        # Authority lines need verbosity 2. Let codesign finish before matching under pipefail.
        local signature
        if ! signature=$(codesign --display --verbose=2 "$app" 2>&1) ||
            ! grep -q '^Authority=Developer ID Application:' <<< "$signature"; then
            say "The Mac app isn't signed with the Developer ID." >&2
            bad=1
        fi
        xcrun stapler validate "$dmg" >/dev/null || { say "The disk image's notarization isn't stapled." >&2; bad=1; }
        spctl --assess --type open --context context:primary-signature "$dmg" 2>/dev/null || { say "Gatekeeper doesn't take the disk image." >&2; bad=1; }
    fi
    python3 -I scripts/disk-image-in-time.py 60 "$dmg" hdiutil detach "$mount" >/dev/null || true
    rmdir "$mount" 2>/dev/null || true
    return "$bad"
}

build() {
    release_of "$@"
    [[ ${#REST[@]} == 0 ]] || usage
    [[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || die "a release is built on a Mac with Apple silicon."
    windows_signing
    if [[ -d "$R/release" ]]; then
        say "$VERSION is staged in $R/release already."
        if ((SHIPPING)); then check_pc; fi
        status_of
        return
    fi
    mkdir -p "$R"
    /usr/bin/shlock -f "$R/build.lock" -p $$ || die "a build of $VERSION is running already."
    BUILD_LOCK="$R/build.lock"
    start
    say "Kuvo $VERSION from $COMMIT, in $R${TEST:+ (a test release, signed with the keys in $TEST)}."
    check_kept
    build_programs
    # (The Mac app's release names every pack: the four that are done are taken as they are.)
    step packs build_packs
    step mac build_mac
    wait_for_signature box
    step carried build_carried
    local target
    for target in $PC_TARGETS; do step "pc-$target" build_pc "$target"; done
    step install-sh build_install_sh
    if ((SHIPPING)); then check_pc; fi
    wait_for_signature apps
    step assemble assemble
    rm -rf "$R/tmp"
    say ""
    say "Staged: $R/release"
    cat "$R/times"
    if [[ -z "$TEST" && "$SHIPPING" == 0 ]]; then
        say "Next, in your own Terminal: scripts/release.sh publish $VERSION --dry-run, then without --dry-run."
    fi
}

# --- Signing ------------------------------------------------------------------------------------

# What the build waits for, signed: first the Mac's box programs and Kuvo Helper (notarized), their packs
# and the release every installer carries; then, once the installers are built, the Mac app and its disk
# image (notarized), its feed, and the release computers read, naming the apps.
sign() {
    release_of "$@"
    [[ ${#REST[@]} == 0 ]] || usage
    [[ -f "$R/meta.json" ]] || die "nothing of $VERSION is built yet: scripts/release.sh build $VERSION first."
    COMMIT=$(json "$R/meta.json" commit)
    APP_ID=$(json "$R/meta.json" appId)
    [[ -z "$(git status --porcelain --untracked-files=no)" ]] && goes_on_from "$COMMIT" ||
        die "sign from the commit $VERSION is built from ($COMMIT), with no changes."
    /usr/bin/shlock -f "$R/sign.lock" -p $$ || die "it's being signed already."
    trap 'rm -f "$R/sign.lock"' EXIT
    trap 'exit 130' INT TERM HUP
    rm -f "$R/sign-failed"
    mkdir -p "$R/tmp"
    export TMPDIR="$R/tmp"
    local stage=""
    if [[ ! -e "$R/done/sign-box" && -e "$R/done/packs" && -e "$R/done/mac" ]]; then stage=box
    elif [[ -e "$R/done/sign-box" && ! -e "$R/done/sign-apps" && -e "$R/done/install-sh" ]]; then stage=apps
    else say "Nothing of $VERSION waits to be signed."; return 0
    fi
    check_release_key
    local id log="$R/signed/sign-$stage.log" status
    id=$(identity) || exit 1
    mkdir -p "$R/signed"
    # (In a subshell of its own, so any step that fails ends it: what it said goes to the log too.)
    set +e
    (
        set -euo pipefail
        say "Signing $VERSION ($stage), built from $COMMIT, $(date -u +%FT%TZ)."
        if [[ -n "$TEST" ]]; then say "  A test release: the test keys in $TEST, signed ad hoc, not notarized."
        else say "  Developer ID: $(security find-identity -v -p codesigning | grep "$id" | sed 's/^ *[0-9]*) //')"; fi
        if [[ "$stage" == box ]]; then sign_box "$id"; else sign_apps "$id"; fi
    ) 2>&1 | tee "$log"
    status=${PIPESTATUS[0]}
    set -e
    if ((status != 0)); then
        printf 'signing (%s) failed: %s\n' "$stage" "$(tail -n 1 "$log")" > "$R/sign-failed"
        die "signing ($stage) failed: $log says why. Nothing of it counts; run sign again."
    fi
    date -u +%FT%TZ > "$R/done/sign-$stage"
    if [[ -z "$TEST" && -f "$BUILD_HOME/releases/sign-request" ]] &&
        grep -qxF "cd '$root' && scripts/release.sh sign $VERSION" "$BUILD_HOME/releases/sign-request"; then
        rm -f "$BUILD_HOME/releases/sign-request"
    fi
    say "Signed ($stage). What it did: $log"
}

codesign_program() {
    local id=$1 file=$2
    if [[ "$id" == - ]]; then codesign --force --sign - --options runtime "$file"
    else codesign --force --sign "$id" --options runtime --timestamp "$file"; fi
    codesign --verify --strict "$file"
}

sign_box() {
    local id=$1 target dir work="$R/signed/box-work"
    local bridge
    bridge=$(json "$R/meta.json" bridge)
    python3 scripts/release-modes.py "$R/mac/build/Kuvo.app" "$R/mac/helper/bin/Kuvo Helper.app" \
        "$R"/packs/*/box-*.tar.gz "$bridge"/box-*.tar.gz
    rm -rf "$work" "$R/signed/carried"
    mkdir -p "$work" "$R/signed/carried"
    # (Stamped before they're signed: a signed one can't be changed.)
    ./scripts/rust-release.sh check-stamp "$R/rust/$VERSION/programs" "$COMMIT" "$VERSION" >/dev/null
    # The Mac's two programs for each processor, and Kuvo Helper, with its entitlements.
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        dir="$work/$target"
        mkdir "$dir"
        cp -p "$(programs "$target")/kuvo-box" "$(programs "$target")/kuvo-keeper" "$dir/"
        codesign_program "$id" "$dir/kuvo-box"
        codesign_program "$id" "$dir/kuvo-keeper"
        say "  signed $target's kuvo-box and kuvo-keeper"
    done
    local helper="$work/Kuvo Helper.app"
    ditto "$R/mac/helper/bin/Kuvo Helper.app" "$helper"
    local args=(--force --sign "$id" --options runtime --identifier "$APP_ID.box" --entitlements mac/helper/KuvoHelper.entitlements)
    [[ "$id" == - ]] || args+=(--timestamp)
    codesign "${args[@]}" "$helper"
    codesign --verify --strict --deep "$helper"
    ./scripts/check-helper.sh "$helper" || die "this Kuvo Helper couldn't ask macOS for what agents reach."
    [[ -n "$TEST" ]] || ./scripts/helper-requirement.sh "$helper" ||
        die "this Kuvo Helper couldn't read the Keychain items of the Macs that run Kuvo."
    say "  signed Kuvo Helper ($APP_ID.box)"
    if [[ -z "$TEST" ]]; then
        ditto -c -k --keepParent "$work" "$R/tmp/mac-programs.zip"
        notarize "$R/tmp/mac-programs.zip"
        xcrun stapler staple "$helper" >/dev/null
        spctl --assess --type execute "$helper" || die "Gatekeeper doesn't take Kuvo Helper."
        say "  stapled Kuvo Helper"
    fi
    # Their packs, the primary one (Apple silicon's), and every other target's beside them.
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        rm -rf "$R/packs/$target"
        ./scripts/box-release.sh --rust-pack "$target" "$work/$target/kuvo-box" "$VERSION" "$R/packs/$target" "$helper" >/dev/null
    done
    for target in $TARGETS; do copy "$R/packs/$target/box-$VERSION-$target.tar.gz" "$R/signed/carried/box-$VERSION-$target.tar.gz"; done
    copy "$R/signed/carried/box-$VERSION-aarch64-apple-darwin.tar.gz" "$R/signed/carried/box-$VERSION.tar.gz"
    # The stored bridge, which older computers that run TypeScript take first: its manifest, checked to be
    # Kuvo's, signed again with the release's key and its pack's address on this release's own tag, where
    # the pack goes too, byte for byte as stored. (Its stored address is the private feed's.)
    mkdir "$work/bridge"
    KUVO_BOX_SIGNING_KEY="$(release_key)" node - "$bridge/boxes.json" "$(sed -n 's/.*RELEASE_UPDATE_KEY: &str = "\(.*\)";/\1/p' box/crates/kuvo_keeper/src/manifest.rs)" \
        "$ADDRESS/download/v$VERSION" > "$work/bridge/boxes.json" <<'EOF'
const crypto = require("node:crypto"), fs = require("node:fs");
const [file, pinned, address] = process.argv.slice(2);
const stored = JSON.parse(fs.readFileSync(file, "utf8"));
const spki = raw => crypto.createPublicKey({ type: "spki", format: "der", key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), Buffer.from(raw, "base64")]) });
const before = Buffer.from(stored.manifest, "base64");
if (!Buffer.from(stored.key, "base64").equals(Buffer.from(pinned, "base64")) || !crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), before]), spki(pinned), Buffer.from(stored.signature, "base64"))) {
  console.error("The stored bridge isn't signed with Kuvo's release key."); process.exit(1);
}
const manifest = JSON.parse(before);
manifest.pack = { ...manifest.pack, url: `${address}/box-${manifest.version}.tar.gz` };
const bytes = Buffer.from(JSON.stringify(manifest));
const key = crypto.createPrivateKey(process.env.KUVO_BOX_SIGNING_KEY);
process.stdout.write(JSON.stringify({ manifest: bytes.toString("base64"), signature: crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), key).toString("base64"),
  key: crypto.createPublicKey(key).export({ type: "spki", format: "der" }).subarray(-32).toString("base64url") }) + "\n");
EOF
    cp -p "$bridge"/box-*.tar.gz "$work/bridge/"
    bridge="$work/bridge"
    KUVO_BOX_SIGNING_KEY="$(release_key)" KUVO_BOX_SPREADS=1 node scripts/sign-box.mjs "$VERSION" "$R/signed/carried/box-$VERSION.tar.gz" \
        "$ADDRESS/download/v$VERSION/box-$VERSION.tar.gz" --rust-packs --bridge "$bridge/boxes.json" > "$work/boxes.json"
    mv "$work/boxes.json" "$R/signed/carried/boxes.json"
    # Legacy readers fetch this pack from the version tag using the signed bridge record.
    cp -p "$bridge"/box-*.tar.gz "$R/signed/bridge-pack.tar.gz"
    say "  signed the release every installer carries: boxes.json, naming the six packs and the bridge"
}

# The name of the bridge's pack, as the signed release names it.
bridge_pack_name() {
    node -e 'const m = JSON.parse(Buffer.from(JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).manifest, "base64")); process.stdout.write(new URL(JSON.parse(Buffer.from(JSON.parse(m.bridge).manifest, "base64")).pack.url).pathname.split("/").pop())' "$R/signed/carried/boxes.json"
}

sign_apps() {
    local id=$1 work="$R/signed/mac-work" app
    python3 scripts/release-modes.py "$R"/pc/{Kuvo-linux-*,app-"$VERSION"-*}.tar.gz "$R"/pc/KuvoSetup-*.exe
    rm -rf "$work" "$R/signed/mac"
    mkdir -p "$work" "$R/signed/mac"
    app="$work/Kuvo.app"
    ditto "$R/mac/build/Kuvo.app" "$app"
    # (Before it's signed: a signed one can't be changed.)
    mac_program_is_stamped "$app/Contents/MacOS/kuvo"
    # The native installer reads only its own target. The bridge travels in boxes.json.
    local release="$app/Contents/Resources/box-release"
    rm -rf "$release"
    mkdir "$release"
    cp -p "$R/signed/carried/boxes.json" "$R/signed/carried/box-$VERSION-aarch64-apple-darwin.tar.gz" "$release/"
    cp -p "$R/packs/aarch64-apple-darwin/kuvo-install" "$R/packs/aarch64-apple-darwin/kuvo-install-bin" "$release/"
    if [[ "$id" == - ]]; then
        SIGN_IDENTITY=- ./scripts/sign-desktop-app.sh "$app"
    else
        KUVO_SIGNED_KEYS=1 SIGN_IDENTITY="$id" ./scripts/sign-desktop-app.sh "$app"
    fi
    ./scripts/check-desktop-app.sh "$app"
    if [[ -z "$TEST" ]]; then
        ditto -c -k --keepParent "$app" "$R/tmp/app.zip"
        notarize "$R/tmp/app.zip"
        xcrun stapler staple "$app" >/dev/null
        say "  stapled Kuvo.app"
    fi
    # The Mac app as its computer's Kuvo updates it: the bundle, signed and stapled, as ditto packs it.
    local mac_pack="$R/signed/mac/app-$VERSION-aarch64-apple-darwin.zip"
    ditto -c -k --keepParent "$app" "$mac_pack"
    python3 scripts/release-modes.py "$mac_pack"
    printf '%s\n' "$COMMIT" > "$mac_pack.built-from"
    say "  packed Kuvo.app for updates"
    local dmg_identity=""
    [[ "$id" == - ]] || dmg_identity=$id
    APP="$app" DMG="$R/signed/mac/Kuvo.dmg" SIGN_IDENTITY="$dmg_identity" ./scripts/build-dmg.sh
    if [[ -z "$TEST" ]]; then
        notarize "$R/signed/mac/Kuvo.dmg"
        xcrun stapler staple "$R/signed/mac/Kuvo.dmg" >/dev/null
        spctl --assess --type open --context context:primary-signature "$R/signed/mac/Kuvo.dmg" || die "Gatekeeper doesn't take the disk image."
        say "  stapled Kuvo.dmg"
    fi
    # The Mac's feed: one item, signed with the feed's key (a test's, or the one in the login Keychain).
    printf 'Kuvo %s.\n' "$VERSION" > "$work/notes.md"
    if [[ -n "$TEST" ]]; then
        SPARKLE_PRIVATE_KEY="$(cat "$TEST/sparkle.seed")" ./scripts/appcast.sh "$VERSION" "$R/signed/mac/Kuvo.dmg" "$ADDRESS/download/v$VERSION/Kuvo.dmg" "$work/notes.md" > "$work/item.xml"
    else
        env -u SPARKLE_PRIVATE_KEY ./scripts/appcast.sh "$VERSION" "$R/signed/mac/Kuvo.dmg" "$ADDRESS/download/v$VERSION/Kuvo.dmg" "$work/notes.md" > "$work/item.xml"
    fi
    python3 scripts/merge-appcast.py "$work/item.xml" > "$R/signed/mac/appcast.xml"
    say "  signed the Mac's feed item for Kuvo.dmg"
    # The release computers read: the carried one, naming the four apps.
    KUVO_BOX_SIGNING_KEY="$(release_key)" node scripts/sign-box.mjs --apps "$R/signed/carried/boxes.json" "$ADDRESS/download/v$VERSION" \
        "$R/pc/app-$VERSION-x86_64-pc-windows-gnullvm.tar.gz" "$R/pc/app-$VERSION-aarch64-pc-windows-gnullvm.tar.gz" \
        "$R/pc/app-$VERSION-x86_64-unknown-linux-musl.tar.gz" "$R/pc/app-$VERSION-aarch64-unknown-linux-musl.tar.gz" "$mac_pack" > "$work/boxes.json"
    mv "$work/boxes.json" "$R/signed/boxes.json"
    say "  signed boxes.json, naming the apps of the Mac, Windows and Linux"
}

# --- Test keys and a test release's site ---------------------------------------------------------

test_keys() {
    umask 077
    [[ $# == 2 ]] || usage
    local folder=$1 address=${2%/}
    [[ "$address" =~ ^http://127\.0\.0\.1:[0-9]+(/.*)?$ ]] || die "a test release is served on 127.0.0.1: http://127.0.0.1:<port>[/path]."
    [[ ! -e "$folder" ]] || die "$folder is there already."
    mkdir -p "$folder"
    node - "$folder" "$address" <<'EOF'
const crypto = require("node:crypto"), fs = require("node:fs"), path = require("node:path");
const [folder, address] = process.argv.slice(2);
const write = (name, data, mode = 0o600) => fs.writeFileSync(path.join(folder, name), data, { mode });
const release = crypto.generateKeyPairSync("ed25519");
write("release.pem", release.privateKey.export({ type: "pkcs8", format: "pem" }));
const sparkle = crypto.generateKeyPairSync("ed25519");
write("sparkle.seed", Buffer.from(sparkle.privateKey.export({ format: "jwk" }).d, "base64url").toString("base64"));
const raw = key => key.export({ type: "spki", format: "der" }).subarray(-32).toString("base64");
write("keys.json", JSON.stringify({ release: raw(release.publicKey), sparkle: raw(sparkle.publicKey) }, null, 2) + "\n", 0o644);
write("address", address + "\n", 0o644);
write("boat-key", "boat_test_" + crypto.randomBytes(16).toString("hex") + "\n"); // For a stand-in for Boat.
write("test-keys", "Test keys for scripts/release.sh: a release signed with them is a test's, and never published.\n", 0o644);
EOF
    say "Test keys in $folder; their release is served at $address. Its release key's public half (KUVO_TEST_RELEASE_KEY): $(json "$folder/keys.json" release)"
}

# A test release laid out as GitHub serves it once published, by the same plan (scripts/release-lanes.mjs):
# its own tag's files (a stable release's under latest/ too), then the beta tag's, install.ps1 and install.sh last. Each file
# is copied beside its place and renamed. Laying out 0.8.0 pins its feeds in the test folder.
site() {
    release_of "$@"
    [[ -n "$TEST" && ${#REST[@]} == 1 ]] || die "site takes a test release: site <version> --test <folder> <site>."
    [[ -d "$R/release" ]] || die "$VERSION isn't staged."
    local site=${REST[0]} name
    mkdir -p "$site/download/v$VERSION" "$site/download/beta" "$R/tmp"
    site=$(cd "$site" && pwd -P)
    put() { copy "$1" "$2.new" && mv "$2.new" "$2"; }
    PLAN="$R/tmp/plan.json"
    lanes plan "$VERSION" "$R/release/files.txt" > "$PLAN" || die "no plan for $VERSION (above)."
    FROM="file://$site"
    local latest="$site/latest/download/appcast.xml"
    # Test sites can start empty, or with the shared feed that shipped on v0.7.2.
    if [[ "$LANE" == before && -f "$latest" ]]; then merge_legacy "$latest"; fi
    prepare_files
    python3 scripts/release-modes.py "$R/out"
    while read -r name _ _; do put "$R/out/own/$name" "$site/download/v$VERSION/$name"; done < <(lanes entries "$PLAN" own)
    if [[ "$(json "$PLAN" latest)" == true ]]; then
        rm -rf "$site/latest.new"
        mkdir -p "$site/latest.new/download"
        cp -R "$site/download/v$VERSION/." "$site/latest.new/download/"
        rm -rf "$site/latest"
        mv "$site/latest.new" "$site/latest"
    fi
    while read -r name _ _; do put "$R/out/channel/$name" "$site/download/beta/$name"; done < <(lanes entries "$PLAN" channel)
    if [[ "$LANE" == before && -f "$latest" ]]; then put "$R/tmp/legacy.xml" "$latest"; fi
    [[ "$LANE" != stone ]] || { lanes pins "$R/out/own/appcast.xml" "$R/out/own/boxes.json" > "$TEST/release-gateway.json"; say "0.8.0's feeds pinned in $TEST/release-gateway.json."; }
    say "$VERSION laid out in $site as $ADDRESS serves it."
}

# The name of the channel's live feed (boxes or appcast) for this release: the -current one from 0.8.0 on.
live_name() {
    case "$LANE:$1" in before:boxes) echo boxes.json ;; before:appcast) echo appcast.xml ;; *:boxes) echo boxes-current.json ;; *) echo appcast-current.xml ;; esac
}

# Whether two signed manifests are the same release, signed at other times.
same_release() {
    node scripts/release-check.mjs scheduled "$1" "$2" "$R"
}

# Every file the plan puts on a tag, as it goes there: $R/out/own/<name> and $R/out/channel/<name>. The
# manifest signed as published now is signed once and kept ($R/published/), so a run again puts the same
# bytes everywhere; 0.8.0's frozen feeds are downloaded from its own tag and checked against their pins.
# FROM is where the releases are read (GitHub's, or a test site's folder).
prepare_files() {
    local which name kind source
    while read -r name kind source; do
        case "$kind" in
            scheduled) schedule "$source" ;;
            gateway) gateway "$source" ;;
        esac
    done < <(lanes entries "$PLAN" own; lanes entries "$PLAN" channel)
    for which in own channel; do
        rm -rf "$R/out/$which"
        mkdir -p "$R/out/$which"
        while read -r name kind source; do
            case "$kind" in
                staged) copy "$R/release/$source" "$R/out/$which/$name" ;;
                scheduled) copy "$R/published/$source" "$R/out/$which/$name" ;;
                gateway) copy "$R/gateway/$source" "$R/out/$which/$name" ;;
            esac
        done < <(lanes entries "$PLAN" "$which")
    done
}
schedule() {
    local source=$1 staged="$R/release/$1" out="$R/published/$1" live at
    mkdir -p "$R/published"
    [[ -f "$out" ]] && same_release "$out" "$staged" && return 0
    live=$(live_name boxes)
    # (One a run cut short put on the channel already, or left waiting beside it: kept as it was signed.
    # A stable release's own tag, published already, carries it too: its files never change.)
    rm -rf "$R/tmp/waiting"
    for at in "beta $live" "v$VERSION $live" "beta $live.next"; do
        if fetch "${at% *}" "${at#* }" "$R/tmp/waiting" && same_release "$R/tmp/waiting" "$staged"; then
            mv "$R/tmp/waiting" "$out"
            return 0
        fi
    done
    KUVO_BOX_SIGNING_KEY="$(release_key)" node scripts/sign-box.mjs --schedule "$staged" > "$out.new"
    mv "$out.new" "$out"
}
gateway() {
    local name=$1
    mkdir -p "$R/gateway"
    [[ -f "$R/gateway/$name" ]] && lanes pinned "$R/gateway/$name" "$name" && return 0
    curl -fsSL -o "$R/gateway/$name.new" "$FROM/download/v0.8.0/$name" ||
        die "0.8.0's $name can't be read from its own tag: run it again. Nothing was published."
    lanes pinned "$R/gateway/$name.new" "$name" ||
        die "0.8.0's $name isn't the one pinned in scripts/release-gateway.json: computers before 0.8.0 could be offered another. Nothing was published."
    mv "$R/gateway/$name.new" "$R/gateway/$name"
}

# --- Publishing ---------------------------------------------------------------------------------

# Two questions, never mixed. Is the right file in place? GitHub's own record says so at once: the asset's
# name, id and SHA-256. That decides whether the next step is taken, and a mismatch stops it. Do people get it
# yet? A public address can give an older file for a while (GitHub's cache), so that's asked once, at the very
# end, for every file together (look_until_public). Nothing before it reads a public address.

# What GitHub's API says. It's only read, so it's asked again where it doesn't answer.
ask() {
    local try out
    for try in 1 2 3; do
        if out=$("$GH" api "$@"); then printf '%s\n' "$out"; return 0; fi
        ((try == 3)) || sleep $((try * 2))
    done
    return 1
}
# Releases of the repository, as one JSON array (drafts too, which the tag alone doesn't find).
releases_json() { ask "repos/$REPO/releases?per_page=100" --paginate --slurp; }
# The tag of the release GitHub marks Latest.
latest_tag() {
    ask "repos/$REPO/releases/latest" | node -e 'const { tag_name } = JSON.parse(require("fs").readFileSync(0, "utf8")); if (!tag_name) process.exit(1); console.log(tag_name)' 2>/dev/null
}
# The commit a tag points to, or nothing where there's no such tag.
tag_commit() {
    ask "repos/$REPO/git/matching-refs/tags/$1" | node -e 'console.log(JSON.parse(require("fs").readFileSync(0, "utf8")).find(one => one.ref === `refs/tags/${process.argv[1]}`)?.object?.sha ?? "")' "$1" 2>/dev/null
}
# What a release holds: "<name> <size> <sha256 or -> <id> <state>" a line, or nothing where there's no such
# release; its state in RELEASE_STATE (missing, draft or published).
read_release() {
    local tag=$1 out
    out=$(releases_json | node -e '
const all = JSON.parse(require("fs").readFileSync(0, "utf8")).flat();
const release = all.find(one => one.tag_name === process.argv[1]);
if (!release) { console.log("missing\n\n"); process.exit(0); }
console.log(release.draft ? "draft" : "published");
console.log(release.target_commitish ?? "");
console.log(release.prerelease === true);
for (const asset of release.assets) console.log(`${asset.name} ${asset.size} ${(asset.digest ?? "").replace(/^sha256:/, "") || "-"} ${asset.id} ${asset.state}`);
' "$tag" 2>/dev/null) || die "GitHub's list of releases can't be read (above). Run the command again."
    RELEASE_STATE=$(sed -n '1p' <<< "$out")
    RELEASE_TARGET=$(sed -n '2p' <<< "$out")
    RELEASE_PRERELEASE=$(sed -n '3p' <<< "$out")
    RELEASE_ASSETS=$(tail -n +4 <<< "$out")
}
asset() { awk -v name="$1" '$1 == name' <<< "$RELEASE_ASSETS"; }
asset_id() { awk '{ print $4 }' <<< "$1"; }
sha_of() { shasum -a 256 "$1" | cut -d' ' -f1; }
size_of() { wc -c < "$1" | tr -d ' '; }

# A release's file, as <to>: while publishing the very asset GitHub's record lists (a draft's too), never what
# its public address gives; for a test's site, from its folder.
fetch() {
    local tag=$1 name=$2 to=$3 got="$R/tmp/fetched"
    if [[ -z "${PUBLISHING:-}" ]]; then curl -fsSL -o "$to" "$FROM/download/$tag/$name" 2>/dev/null; return; fi
    rm -rf "$got"
    mkdir -p "$got"
    "$GH" release download "$tag" --repo "$REPO" --pattern "$name" --dir "$got" >/dev/null 2>&1 && mv "$got/$name" "$to"
}
# Whether an asset, as its line in GitHub's record has it, is this file, whole. (GitHub gives most files'
# SHA-256; for one it doesn't, it's the downloaded file's.)
is_file() {
    local tag=$1 line=$2 file=$3 name size sum id state
    read -r name size sum id state <<< "$line"
    [[ "$state" == uploaded ]] || return 1
    if [[ "$sum" == - ]]; then
        fetch "$tag" "$name" "$R/tmp/unsummed" || return 1
        sum=$(sha_of "$R/tmp/unsummed")
    fi
    [[ "$sum" == "$(sha_of "$file")" ]]
}
# Whether a file just put on a release is in place there: under its name, as asset <id> where one is given, with
# its SHA-256. A record that doesn't have the change yet (nothing under the name, or still asset <before>) is
# read again; one with another file is a mismatch at once.
placed() {
    local tag=$1 name=$2 file=$3 before=$4 id=${5:-} try line
    for try in 1 2 3 4 5; do
        read_release "$tag"
        line=$(asset "$name")
        if [[ -n "$line" && "$(asset_id "$line")" != "$before" ]]; then
            [[ -z "$id" || "$(asset_id "$line")" == "$id" ]] && is_file "$tag" "$line" "$file"
            return
        fi
        sleep $((try * 2))
    done
    return 1
}
# A tag's list as `whole` reads it, each SHA-256 known: one GitHub doesn't give ("-") is the SHA-256 of
# the file as it downloads now, so nothing is taken as checked that wasn't.
summed() {
    local tag=$1 name size sum id state
    while read -r name size sum id state; do
        [[ -n "$name" ]] || continue
        if [[ "$sum" == - ]] && fetch "$tag" "$name" "$R/tmp/unsummed"; then sum=$(sha_of "$R/tmp/unsummed"); fi
        echo "$name $size $sum $id $state"
    done <<< "$2"
}

# Every address people get this release from: "<tag> <name> <address> <the file it should give>" a line.
public_addresses() {
    local name old="${GITHUB/%kuvo\/releases/kuvo-code/releases}/latest/download/appcast.xml"
    while read -r name _ _; do echo "v$VERSION $name $GITHUB/download/v$VERSION/$name $R/out/own/$name"; done < <(lanes entries "$PLAN" own)
    while read -r name _ _; do echo "beta $name $GITHUB/download/beta/$name $R/out/channel/$name"; done < <(lanes entries "$PLAN" channel)
    if [[ "$LANE" == before ]]; then
        echo "v0.7.2 appcast.xml $GITHUB/latest/download/appcast.xml $R/out/latest/appcast.xml"
        # (0.7.x and beta.1 ask under the repository's old name.)
        [[ -n "$TEST" ]] || echo "v0.7.2 appcast.xml $old $R/out/latest/appcast.xml"
    elif [[ "$(json "$PLAN" latest)" == true ]]; then
        while read -r name _ _; do
            case "$name" in
                appcast*.xml|boxes.json|boxes-current.json) echo "v$VERSION $name $GITHUB/latest/download/$name $R/out/own/$name" ;;
            esac
        done < <(lanes entries "$PLAN" own)
        [[ -n "$TEST" ]] || echo "v$VERSION appcast.xml $old $R/out/own/appcast.xml"
    fi
}

# Do people get it yet? Asked when nothing is left to change, for all files together. An address that's behind
# is named and looked at again until it's through: that can't undo or hold up anything, so there's no limit.
# What GitHub's record has is read each time too: once another file is in place (a later release's), waiting
# for this one would never end.
look_until_public() {
    local left="$R/tmp/public" tag name url file on latest code behind told=""
    mkdir -p "$R/tmp"
    PLAN="$R/tmp/plan.json"
    lanes plan "$VERSION" "$R/release/files.txt" > "$PLAN" || die "no plan for $VERSION (above)."
    public_addresses > "$left"
    say "Everything of $VERSION is published. Looking whether people get it at each address ($(grep -c . "$left"))…"
    while :; do
        # (No connection: it waits for that as well.)
        if ! latest=$(latest_tag 2>/dev/null); then
            [[ "$told" == offline ]] || say "$(date +%H:%M) GitHub doesn't answer. $VERSION is published all the same. Looking again every minute."
            told=offline
            sleep 60
            continue
        fi
        on=""
        while read -r tag name url file; do
            [[ -f "$file" ]] || die "$file is gone, so there's nothing to compare with. $VERSION is published; scripts/release.sh check $VERSION reads its links."
            if [[ "$tag" != "$on" ]]; then read_release "$tag"; on=$tag; fi
            [[ "$url" != */latest/* || "$latest" == "$tag" ]] ||
                die "GitHub's Latest is $latest now, not $tag. All of $VERSION was published before that; there's nothing left to wait for."
            is_file "$tag" "$(asset "$name")" "$file" ||
                die "$tag has another $name now than $VERSION's, by GitHub's own record. All of $VERSION was published before that; there's nothing left to wait for."
        done < "$left"
        : > "$left.behind"
        behind=""
        while read -r tag name url file; do
            rm -f "$R/tmp/given"
            code=$(curl -sSL --connect-timeout 30 --speed-limit 1 --speed-time 60 --retry 2 -o "$R/tmp/given" -w '%{http_code}' "$url" 2>/dev/null) || code=000
            if [[ "$code" == 200 && "$(sha_of "$R/tmp/given")" == "$(sha_of "$file")" ]]; then continue; fi
            echo "$tag $name $url $file" >> "$left.behind"
            case "$code" in 200) code="still an older file" ;; 000) code="no answer" ;; *) code="not there yet (HTTP $code)" ;; esac
            behind+="  $url: $code"$'\n'
        done < "$left"
        mv "$left.behind" "$left"
        [[ -n "$behind" ]] || break
        if [[ "$behind" != "$told" ]]; then
            say "$(date +%H:%M) GitHub doesn't give people these yet, though each is in place in its own record:"
            printf '%s' "$behind"
            say "  Looking again every minute. Closing this changes nothing, and the same command only looks again."
            told=$behind
        fi
        sleep 60
    done
    say "✓ people get every file of $VERSION, at each address"
}

# 0.7.x and beta.1 always read Latest. Only the shared feed on v0.7.2 was published
# as a moving file. Never change a versioned installer or any later release's files.
merge_legacy() {
    python3 scripts/merge-appcast.py "$R/release/appcast.xml" "$1" --legacy "$VERSION" > "$R/tmp/legacy.xml"
}

prepare_legacy() {
    local name=appcast.xml folder="$R/tmp/legacy"
    check_latest_appcast
    read_release v0.7.2
    # A publish interrupted between delete and rename left the checked feed beside its place.
    if [[ -z "$(asset "$name")" ]]; then name=appcast.xml.next; fi
    rm -rf "$folder"
    mkdir -p "$folder"
    "$GH" release download v0.7.2 --repo "$REPO" --pattern "$name" --dir "$folder" ||
        die "Can't read v0.7.2's shared Sparkle feed. Nothing was published."
    merge_legacy "$folder/$name"
    LEGACY_SOURCE=$(asset "$name")
    [[ -n "$LEGACY_SOURCE" ]] || die "Missing v0.7.2 feed. Nothing was published."
    if [[ "$name" == appcast.xml.next ]] && ! cmp -s "$folder/$name" "$R/tmp/legacy.xml"; then
        die "Finish the interrupted publish of v0.7.2's waiting feed first."
    fi
}

publish_legacy() {
    # The plan can precede this replacement by several uploads.
    check_latest_appcast
    replace_asset v0.7.2 appcast.xml "$R/out/latest/appcast.xml"
}

# What went public is what the plan said, by GitHub's own record. The beta channel isn't touched before.
as_planned() {
    local want=$latest pre=true now="" at="" try
    if ((stable)); then want=$tag pre=false; fi
    for try in 1 2 3 4 5; do
        read_release "$tag"
        now=$(latest_tag) || die "Couldn't read which release is GitHub's Latest. The beta channel wasn't changed. Run the command again."
        at=$(tag_commit "$tag") || die "Couldn't read the tag $tag. The beta channel wasn't changed. Run the command again."
        [[ "$RELEASE_STATE $RELEASE_PRERELEASE $now $at" != "published $pre $want $target" ]] || return 0
        sleep $((try * 2))
    done
    [[ "$RELEASE_STATE" == published ]] || die "GitHub has $tag as $RELEASE_STATE, not published. The beta channel wasn't changed."
    [[ "$RELEASE_PRERELEASE" == "$pre" ]] || die "$tag should be out as $what, and GitHub has it as $([[ "$RELEASE_PRERELEASE" == true ]] && echo "a pre-release" || echo "a stable release"). The beta channel wasn't changed."
    [[ "$now" == "$want" ]] || die "GitHub's Latest is $now, and it should be $want. The beta channel wasn't changed."
    die "The tag $tag is at ${at:-no commit}, and it should be at $target. The beta channel wasn't changed."
}

# How far an earlier run came: "verified", "made" (every change is made, people's links weren't all through
# yet), or nothing.
published_so_far() {
    # Earlier publishers marked a beta uploaded after refreshing only the beta tag.
    [[ "$LANE" != before || -s "$R/done/latest-appcast" ]] || return 0
    if [[ -s "$R/done/publish" ]]; then echo verified
    elif [[ -s "$R/done/upload" ]]; then echo made; fi
}

# The end of every publication. All GitHub changes are made: from here on it only reads, also when it's run again.
verify_publication() {
    phase check
    # (So another release may go out meanwhile.)
    if [[ -n "$PUBLISH_LOCK" ]]; then rm -f "$PUBLISH_LOCK"; PUBLISH_LOCK=""; fi
    look_until_public
    "$here/release.sh" check "$VERSION" ${TEST:+--test "$TEST"} ||
        die "all of $VERSION is published, but its links, read as a computer reads them, didn't check (above). The same command only reads them again."
    date -u +%FT%TZ > "$R/done/publish"
    say "Kuvo $VERSION is published: $GITHUB/tag/v$VERSION"
    image_after_release
}

ship() {
    phase preflight
    unset KUVO_BOX_SIGNING_KEY SPARKLE_PRIVATE_KEY
    export GH_PROMPT_DISABLED=1
    if [[ -z "$TEST" ]]; then
        unset RELEASE_GATEWAY
        export GH_HOST=github.com
    fi
    mkdir -p "$R/tmp"
    /usr/bin/shlock -f "$R/ship.lock" -p $$ || die "Already shipping $VERSION."
    SHIP_LOCK="$R/ship.lock"
    if [[ -n "$TEST" && -f "$R/meta.json" ]]; then
        node - "$R/meta.json" "$TEST/keys.json" "$ADDRESS" <<'EOF' || die "Resume this rehearsal with the original test keys and address, or use a separate BUILD_HOME."
const fs = require("node:fs");
const [meta, keys, address] = process.argv.slice(2);
const previous = JSON.parse(fs.readFileSync(meta));
const current = JSON.parse(fs.readFileSync(keys));
if (!previous.test || previous.address !== address || previous.testKeys?.release !== current.release ||
    previous.testKeys?.sparkle !== current.sparkle) process.exit(1);
EOF
    fi
    case "$(published_so_far)" in
        verified) say "$VERSION was published and verified. Nothing to do."; return ;;
        made) verify_publication; return ;;
    esac
    preflight
    phase build
    build "$VERSION" ${TEST:+--test "$TEST"} </dev/null
    publish
}

# Validate the destination before starting either a build or a standalone publication.
publication() {
    release_of "$@"
    local dry=0 trial="" i=0 target="" said_stable=0
    while ((i < ${#REST[@]})); do
        case "${REST[$i]}" in
            --target) ((i + 1 < ${#REST[@]})) || usage; target=${REST[$((i + 1))]}; [[ "$target" =~ ^[0-9a-f]{40}$ ]] || usage; i=$((i + 2)) ;;
            --dry-run) dry=1; i=$((i + 1)) ;;
            --stable) said_stable=1; i=$((i + 1)) ;;
            --trial) ((i + 1 < ${#REST[@]})) || usage; trial=${REST[$((i + 1))]}; i=$((i + 2)) ;;
            *) usage ;;
        esac
    done
    # A stable release goes to everyone, so it's published only where the command says that in words.
    if [[ "$VERSION" == *-beta.* ]]; then
        ((said_stable == 0)) || die "$VERSION is a beta, and the command says --stable. Nothing was done."
    else
        ((said_stable || dry)) || die "$VERSION is a stable release, which goes to everyone, and the command doesn't say so. Add --stable if you mean it. Nothing was done."
    fi
    if [[ -n "$trial" ]]; then
        # A trial of publishing, against a stand-in for GitHub (a gh of the trial's own, and a web server on this
        # computer at the test's address): only a test release, so nothing it does can reach GitHub.
        [[ -n "$TEST" ]] || die "a trial publishes only a test release."
        [[ "$ADDRESS" =~ ^http://127\.0\.0\.1:[0-9]+$ ]] || die "a trial's releases are served on this computer (http://127.0.0.1:<port>), not at $ADDRESS."
        trial=$(cd "$trial" && pwd -P)
        [[ -x "$trial/gh" ]] || die "$trial has no stand-in gh."
        [[ ! "$trial/gh" -ef "$(command -v gh || true)" ]] || die "The installed gh cannot serve as a trial. Use a local stand-in."
        unset GH_TOKEN GITHUB_TOKEN GH_ENTERPRISE_TOKEN GITHUB_ENTERPRISE_TOKEN
        export GH_HOST=127.0.0.1 GH_CONFIG_DIR="$trial/gh-config" GH_PROMPT_DISABLED=1
        GH="$trial/gh"
        GITHUB=$ADDRESS
    else
        [[ -z "$TEST" ]] || die "a test release is never published."
    fi
    FROM=$GITHUB
    PUBLISHING=1
    if ((SHIPPING)); then
        ((dry == 0)) || usage
        ship
    else
        publish
    fi
}

publish() {
    # (One publish at a time, of any version, its dry run too: two would mix their files on beta.)
    mkdir -p "$BUILD_HOME/releases"
    /usr/bin/shlock -f "$BUILD_HOME/releases/publish.lock" -p $$ || die "a publish is running already: nothing was done."
    PUBLISH_LOCK="$BUILD_HOME/releases/publish.lock"
    [[ -d "$R/release" ]] || die "$VERSION isn't staged: scripts/release.sh build $VERSION."
    if ((dry == 0)); then
        case "$(published_so_far)" in
            verified) say "$VERSION was published and verified. Nothing to do."; return ;;
            made) verify_publication; return ;;
        esac
    fi
    COMMIT=$(json "$R/meta.json" commit)
    APP_ID=$(json "$R/meta.json" appId)
    mkdir -p "$R/tmp"
    export TMPDIR="$R/tmp"
    phase release-check
    say "Checking $VERSION as it's staged…"
    node scripts/release-check.mjs "$([[ -n "$trial" ]] && echo listed || echo publishable)" "$R" || die "it isn't publishable (above): nothing was done."
    check_media "$R/release" || die "the release files aren't publishable (above): nothing was done."
    check_release_key
    "$GH" auth status >/dev/null 2>&1 || die "gh isn't signed in: gh auth login."
    phase release-target
    # The commit the files are built from, the one checked out here and the tag's have to be the same.
    [[ "$(json "$R/meta.json" version)" == "$VERSION" ]] || die "$R holds $(json "$R/meta.json" version), not $VERSION. Nothing was done."
    [[ -z "$(git status --porcelain --untracked-files=no)" ]] || die "This checkout has changes not committed, so it isn't the commit $VERSION is built from ($COMMIT). Nothing was done."
    goes_on_from "$COMMIT" || die "$VERSION is built from $COMMIT, and this checkout is at $(git rev-parse HEAD). Publish it from the commit it's built from. Nothing was done."
    if [[ -s "$R/published/target" ]]; then
        local approved
        approved=$(cat "$R/published/target")
        [[ "$approved" =~ ^[0-9a-f]{40}$ ]] || die "The recorded publication target is unreadable."
        [[ -z "$target" || "$target" == "$approved" ]] || die "This upload started with a different target ($approved)."
        target=$approved
    fi
    if [[ -z "$trial$target" && "$SHIPPING" == 1 ]]; then
        target=$(GH="$GH" node scripts/release-target.mjs "$REPO" "$VERSION" "$COMMIT" --auto) ||
            die "Couldn't match public main or the build commit. Give --target with the exact public SHA."
    else
        target=${target:-$COMMIT}
        [[ -z "$trial" || "$target" == "$COMMIT" ]] || die "A trial takes only its build commit."
        GH="$GH" node scripts/release-target.mjs "$REPO" "$VERSION" "$COMMIT" "$target" || die "Couldn’t verify the public commit. Nothing was published."
    fi
    phase publish-plan

    local tag="v$VERSION" name kind source plan=() stable=0 what="a beta" latest
    [[ "$VERSION" == *-beta.* ]] || { stable=1; what="the latest release"; }
    PLAN="$R/tmp/plan.json"
    lanes plan "$VERSION" "$R/release/files.txt" > "$PLAN" || die "no plan for $VERSION (above): nothing was done."
    # (After 0.8.0, its pinned feeds go on every release: without the pins, nothing is published.)
    if [[ "$LANE" == after ]] && ! node --input-type=module -e 'import { gatewayPins } from "./scripts/release-lanes.mjs"; process.exit(gatewayPins() ? 0 : 1)'; then
        die "0.8.0's appcast.xml and boxes.json aren't pinned in scripts/release-gateway.json: nothing after 0.8.0 is published before. Nothing was done."
    fi
    latest=$(latest_tag) || die "Couldn't read which release is GitHub's Latest, and it has to stay known. Nothing was done."
    ((stable)) || [[ "$latest" != "$tag" ]] || die "GitHub's Latest is $tag, and a beta never is. Nothing was done."
    read_release "$tag"
    local own_state=$RELEASE_STATE own_assets
    own_assets=$(summed "$tag" "$RELEASE_ASSETS")
    if [[ "$own_state" == draft && "$RELEASE_TARGET" != "$target" ]]; then
        die "The existing draft targets $RELEASE_TARGET instead of $target. Nothing was published."
    fi
    case "$own_state" in
        missing) plan+=("make the release $tag (a draft, of $target)") ;;
        draft) plan+=("go on with the draft $tag") ;;
        published) plan+=("$tag is published already: its files are only checked") ;;
    esac
    local line
    while read -r name kind source; do
        line=$(RELEASE_ASSETS=$own_assets asset "$name")
        case "$kind" in
            staged)
                if [[ -z "$line" ]]; then
                    [[ "$own_state" != published ]] || die "$tag is published without $name: a published release's files never change. Nothing was done."
                    plan+=("upload $name to $tag ($(size_of "$R/release/$source") bytes)")
                elif [[ "$(awk '{print $3}' <<< "$line")" != "$(sha_of "$R/release/$source")" ]]; then
                    [[ "$own_state" != published ]] || die "$tag is published with another $name: a published release's files never change. Nothing was done."
                    plan+=("upload $name to $tag again: what's there isn't this file")
                fi ;;
            scheduled)
                [[ -n "$line" || "$own_state" != published ]] || die "$tag is published without $name: a published release's files never change. Nothing was done."
                [[ -n "$line" ]] || plan+=("sign $source as published now, and upload it to $tag as $name") ;;
            gateway)
                [[ -n "$line" || "$own_state" != published ]] || die "$tag is published without $name: a published release's files never change. Nothing was done."
                [[ -n "$line" ]] || plan+=("upload 0.8.0's own $name to $tag, as pinned, for every computer before 0.8.0") ;;
        esac
    done < <(lanes entries "$PLAN" own)
    [[ "$own_state" == published ]] || plan+=("check $tag holds every file it should, by GitHub's own record, then publish it as $what")
    read_release beta
    local beta_state=$RELEASE_STATE
    [[ "$beta_state" != published || "$RELEASE_PRERELEASE" == true ]] || die "The beta tag's release isn't a pre-release on GitHub, and the beta channel has to be one. Nothing was done."
    # (Never a version older than the one the beta channel has: its computers wouldn't take it, and
    # install.sh and install.ps1 would put the older one on new computers.)
    # Every file that says it is read, the frozen 0.8.0 ones and the live ones (a publish that stopped between
    # them leaves them apart); one that's there but can't be read stops it. A stable release after 0.8.0 reads
    # the latest release's live feed too.
    local said where said_on=()
    if [[ "$beta_state" == published ]]; then
        for said in boxes.json appcast.xml boxes-current.json appcast-current.xml; do
            [[ -z "$(asset "$said")" ]] || said_on+=("beta $said")
        done
    fi
    if ((stable)) && [[ "$LANE" == after ]]; then
        said_on+=("$latest boxes-current.json" "$latest appcast-current.xml")
    fi
    for where in ${said_on[@]+"${said_on[@]}"}; do
        said=${where#* }
        fetch "${where% *}" "$said" "$R/tmp/now-$said" ||
            die "$said on ${where% *} can't be read, so it isn't known which version it has: run the command again. Nothing was done."
        node --input-type=module - "$R/tmp/now-$said" "$VERSION" <<'EOF' || die "$said on ${where% *} has a newer release than $VERSION. Nothing was done."
import fs from "node:fs";
import { newerVersion } from "./scripts/release-version.mjs";
const [file, mine] = process.argv.slice(2);
const text = fs.readFileSync(file, "utf8");
const versions = file.endsWith(".xml")
  ? [...text.matchAll(/<sparkle:shortVersionString>([^<]+)</g)].map(match => match[1].trim())
  : [JSON.parse(Buffer.from(JSON.parse(text).manifest, "base64")).version];
process.exit(versions.length && versions.every(version => version === mine || newerVersion(mine, version)) ? 0 : 1);
EOF
    done
    [[ "$beta_state" != missing ]] || plan+=("make the release beta (a prerelease, of $target): the beta channel's fixed tag")
    [[ "$beta_state" != draft ]] || die "the beta tag's release is a draft: it has to be published. Nothing was done."
    while read -r name kind source; do
        case "$kind" in
            scheduled) plan+=("put $name on beta: $source signed as published now (each computer switches when ready)") ;;
            gateway) plan+=("put 0.8.0's own $name on beta, as pinned (uploaded beside it, checked, then renamed in place of the one there)") ;;
            *) plan+=("put $name on beta (uploaded beside it, checked, then renamed in place of the one there)") ;;
        esac
    done < <(lanes entries "$PLAN" channel)
    local LEGACY_SOURCE=""
    if [[ "$LANE" == before ]]; then
        prepare_legacy
        plan+=("refresh appcast.xml on v0.7.2 (Latest) with $VERSION on beta and the original 0.7.2 stable item")
    fi
    plan+=("check the beta tag holds every file it should, then look until people get each file at its address")
    say ""
    say "Publishing Kuvo $VERSION (built from $COMMIT, tag at $target) on github.com/$REPO:"
    local i=1
    for line in "${plan[@]}"; do say "  $i. $line"; i=$((i + 1)); done
    say "Checked:"
    if [[ "$target" == "$COMMIT" ]]; then say "  The files, this checkout and the tag: one commit, $COMMIT."
    else say "  The files are built from $COMMIT, and the tag's commit $target holds the very same source."; fi
    if ((stable == 0)); then say "  A beta: a pre-release, on the beta channel. GitHub's Latest stays $latest."
    elif [[ "$latest" == "$tag" ]]; then say "  A stable release, for everyone: it's GitHub's Latest already."
    elif ((said_stable)); then say "  A stable release, for everyone, as the command says: GitHub's Latest becomes $tag instead of $latest."
    else say "  A stable release, for everyone: GitHub's Latest would become $tag instead of $latest. To publish it the command has to say --stable."; fi
    if ((dry)); then say "(A dry run: nothing was done.)"; return 0; fi
    phase publish

    mkdir -p "$R/published"
    echo "$target" > "$R/published/target.new"
    mv "$R/published/target.new" "$R/published/target"

    # Every file as it goes up: the manifest signed as published now, 0.8.0's frozen feeds checked.
    prepare_files
    if [[ "$LANE" == before ]]; then mkdir -p "$R/out/latest"; copy "$R/tmp/legacy.xml" "$R/out/latest/appcast.xml"; fi
    python3 scripts/release-modes.py "$R/out"

    # 1. The release's own tag, as a draft no one sees, until every file is there and checked.
    if [[ "$own_state" == missing ]]; then
        local kind_flag=(--prerelease) notes
        ((stable)) && kind_flag=(--latest=false)
        notes=$(lanes notes "$VERSION")
        "$GH" release create "$tag" --repo "$REPO" --draft "${kind_flag[@]}" --target "$target" --title "Kuvo $VERSION" \
            --notes "$notes" >/dev/null || die "the draft $tag couldn't be made: nothing is public. Run the command again."
        own_state=draft
    fi
    if [[ "$own_state" == draft ]]; then
        read_release "$tag"
        while read -r name _ _; do
            local file="$R/out/own/$name"
            line=$(asset "$name")
            if is_file "$tag" "$line" "$file"; then say "✓ $name is on $tag"; continue; fi
            [[ -z "$line" ]] || "$GH" release delete-asset "$tag" "$name" --repo "$REPO" --yes >/dev/null ||
                die "the $name on the draft $tag couldn't be deleted to make way: nothing is public. Run the command again."
            "$GH" release upload "$tag" "$file" --repo "$REPO" >/dev/null || die "$name couldn't be uploaded: nothing is public. Run the command again."
            placed "$tag" "$name" "$file" "$(asset_id "$line")" ||
                die "$name on $tag isn't the file that was uploaded, by GitHub's own record (its SHA-256): nothing is public. Run the command again."
            say "✓ uploaded $name to $tag"
        done < <(lanes entries "$PLAN" own)
        # (Never published short of a file: a stable release becomes what every computer reads.)
        read_release "$tag"
        summed "$tag" "$RELEASE_ASSETS" | lanes whole "$PLAN" own "$R/out/own" || die "$tag isn't whole (above), so it isn't published: run the command again."
        local as=(--prerelease --latest=false)
        ((stable)) && as=(--prerelease=false --latest)
        "$GH" release edit "$tag" --repo "$REPO" --draft=false "${as[@]}" >/dev/null || die "GitHub didn't take the word to publish $tag. The beta channel wasn't changed. Run the command again."
        say "✓ published $tag as $what"
    else
        lanes whole "$PLAN" own "$R/out/own" <<< "$own_assets" || die "$tag is published, but not whole (above): a published release's files never change. Nothing on beta was changed."
    fi
    as_planned
    if [[ "$LANE" == stone ]]; then
        lanes pins "$R/out/own/appcast.xml" "$R/out/own/boxes.json" > "$R/release-gateway.json"
        if [[ -n "$TEST" ]]; then cp "$R/release-gateway.json" "$TEST/release-gateway.json"
        else say "0.8.0's feeds, as every release after it carries them: cp '$R/release-gateway.json' scripts/release-gateway.json, then commit it."; fi
    fi

    # 2. The beta tag's files, each in one rename: the installers, the frozen feeds, the live ones, install.ps1 and install.sh last.
    if [[ "$beta_state" == missing ]]; then
        "$GH" release create beta --repo "$REPO" --prerelease --latest=false --target "$target" --title "Kuvo beta" \
            --notes "The beta channel: its newest release's files. Each version's own are on its tag." >/dev/null ||
            die "the beta tag's release couldn't be made. Run the command again."
    fi
    while read -r name _ _; do replace_asset beta "$name" "$R/out/channel/$name"; done < <(lanes entries "$PLAN" channel)
    read_release beta
    summed beta "$RELEASE_ASSETS" | lanes whole "$PLAN" channel "$R/out/channel" || die "the beta tag isn't whole (above): run the command again."
    mkdir -p "$R/done"
    if [[ "$LANE" == before ]]; then step latest-appcast publish_legacy; fi
    say ""
    date -u +%FT%TZ > "$R/done/upload"
    verify_publication
}

# Puts a file on a channel: uploaded beside the one there under another name, checked, then renamed in
# its place, so its address never gives half a file or another release's. (GitHub takes no file under a name
# that's in use, so the old one is deleted first: for that one request its address gives nothing. Nothing
# comes between the two: Ctrl-C and a closed Terminal wait, and the rename is tried again before it gives up.
# Cut short there all the same, the file is missing until the command is run again.)
replace_asset() {
    local tag=$1 name=$2 file=$3 next="$2.next" line waiting before
    read_release "$tag"
    line=$(asset "$name")
    waiting=$(asset "$next")
    before=$(asset_id "$line")
    if [[ "$tag" != beta ]]; then
        [[ "$tag" == v0.7.2 && "$name" == appcast.xml && "$LANE" == before &&
           "${line:-$waiting}" == "$LEGACY_SOURCE" ]] || die "The shared feed changed. Run the command again."
    fi
    if is_file "$tag" "$line" "$file"; then say "✓ $name on $tag is the one"; return; fi
    # (Cut short before: the one waiting beside it, checked, goes in place now.)
    if ! is_file "$tag" "$waiting" "$file"; then
        [[ "$tag" == beta || -n "$line" ]] || die "Couldn't verify the waiting feed on $tag. Run the command again."
        [[ -z "$waiting" ]] || "$GH" release delete-asset "$tag" "$next" --repo "$REPO" --yes >/dev/null ||
            die "the $next left on $tag couldn't be deleted. Run the command again."
        mkdir -p "$R/tmp/next"
        copy "$file" "$R/tmp/next/$next"
        "$GH" release upload "$tag" "$R/tmp/next/$next" --repo "$REPO" >/dev/null || die "$name couldn't be uploaded to $tag: run the command again."
        placed "$tag" "$next" "$file" "$(asset_id "$waiting")" ||
            die "$next on $tag isn't the file that was uploaded, by GitHub's own record (its SHA-256). The $name there is as it was. Run the command again."
        waiting=$(asset "$next")
        [[ "$tag" == beta || "$(asset "$name")" == "$line" ]] || die "The shared feed changed. Run the command again."
    fi
    trap '' INT TERM HUP
    if [[ -n "$line" ]] && ! "$GH" release delete-asset "$tag" "$name" --repo "$REPO" --yes >/dev/null; then
        trap 'exit 130' INT TERM HUP
        die "the $name on $tag couldn't be deleted to make way: run the command again (it's as it was)."
    fi
    rename_asset "$tag" "$(asset_id "$waiting")" "$name" "$file" "$before"
}
# The file waiting as asset <id> renamed <name>, tried again before it gives up; then checked in GitHub's record.
rename_asset() {
    local tag=$1 id=$2 name=$3 file=$4 before=$5 try renamed=0
    for try in 1 2 3 4 5 6; do
        if "$GH" api -X PATCH "repos/$REPO/releases/assets/$id" -f name="$name" >/dev/null; then renamed=1; break; fi
        sleep $((try * 2))
    done
    trap 'exit 130' INT TERM HUP
    ((renamed)) || die "$name.next couldn't be put in place of $name on $tag: run the command again."
    placed "$tag" "$name" "$file" "$before" "$id" || die "$name on $tag isn't the file it should be, by GitHub's own record (its id and SHA-256). Run the command again."
    say "✓ $name on $tag"
}

# --- Checking and status ------------------------------------------------------------------------

check() {
    release_of "$@"
    local from=$ADDRESS
    case "${#REST[@]}" in 0) ;; 2) [[ "${REST[0]}" == --from ]] || usage; from=${REST[1]} ;; *) usage ;; esac
    node scripts/release-check.mjs served "$from" "$VERSION" ${TEST:+"$R"}
}

status_of() {
    say "Kuvo $VERSION: $R"
    [[ -f "$R/meta.json" ]] || { say "  nothing built yet"; return; }
    say "  from $(json "$R/meta.json" commit), at $(json "$R/meta.json" address)${TEST:+ (a test release)}"
    local name
    for name in rust mac-program packs mac sign-box carried pc-windows-x64 pc-windows-arm64 pc-linux-x64 pc-linux-arm64 install-sh pc-checked sign-apps assemble latest-appcast upload publish; do
        [[ "$name" != latest-appcast || "$LANE" == before ]] || continue
        if [[ -e "$R/done/$name" ]]; then say "  ✓ $name  $(cat "$R/done/$name")"; else say "  · $name"; fi
    done
    image_status
    [[ ! -d "$R/release" ]] || say "  staged: $R/release ($(du -sh "$R/release" | cut -f1))"
}
status() { release_of "$@"; status_of; }

SHIPPING=0
# No release with the Marketplace list's test key, from its first step to its last. (The box doesn't
# build with it either: box/crates/kuvo_keeper/src/marketplace_key.rs.)
case "${1:-}" in
    ship|build|sign|publish) ./scripts/marketplace-pin.sh >/dev/null || die "nothing was done." ;;
esac
phase() {
    PHASE=$1
    say "→ $PHASE"
}
finish_release() {
    local status=$?
    # (What still compiles beside the step that ended: its group, which this script started.)
    if [[ -n "${BESIDE:-}" ]]; then kill -TERM -- "-$BESIDE" 2>/dev/null || true; wait "$BESIDE" 2>/dev/null || true; fi
    [[ -z "${PUBLISH_LOCK:-}" ]] || rm -f "$PUBLISH_LOCK"
    [[ -z "${BUILD_LOCK:-}" ]] || rm -f "$BUILD_LOCK"
    [[ -z "${SHIP_LOCK:-}" ]] || rm -f "$SHIP_LOCK"
    if ((status)) && [[ "$PHASE" == check ]]; then
        printf 'Stopped at check. All of %s is published; the same command only looks again: %s\n' "$VERSION" "$RESUME" >&2
    elif ((SHIPPING && status)) && [[ "$PHASE" != arguments ]]; then
        printf 'Stopped at %s. Resume with %s\n' "$PHASE" "$RESUME" >&2
    fi
}
case "${1:-}" in
    ship|build|publish)
        PHASE=arguments BESIDE="" BUILD_LOCK="" SHIP_LOCK="" PUBLISH_LOCK=""
        printf -v RESUME '%q ' scripts/release.sh "$@"
        trap finish_release EXIT
        trap 'exit 130' INT TERM HUP ;;
esac
case "${1:-}" in
    ship) [[ $# -ge 2 ]] || usage
        SHIPPING=1
        shift
        publication "$@" ;;
    build) shift; [[ $# -ge 1 ]] || usage; build "$@" ;;
    sign) shift; [[ $# -ge 1 ]] || usage; sign "$@" ;;
    publish) shift; [[ $# -ge 1 ]] || usage; publication "$@" ;;
    check) shift; [[ $# -ge 1 ]] || usage; check "$@" ;;
    status) shift; [[ $# -ge 1 ]] || usage; status "$@" ;;
    image) shift; [[ $# -ge 1 ]] || usage; image "$@" ;;
    test-keys) shift; test_keys "$@" ;;
    site) shift; [[ $# -ge 1 ]] || usage; site "$@" ;;
    *) usage ;;
esac
