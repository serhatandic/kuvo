#!/bin/bash
# One release of Kuvo for every system, from one commit: built here and on the Windows PC, signed in
# your own Terminal, checked whole, and published on GitHub. docs/releases.md says the order.
#
#   scripts/release.sh ship <version> [--target <full public commit>]
#       preflight, build, sign, package, check and publish. Type the version once to confirm.
#       For a rehearsal use ship <version> --test <keys> --trial <local gh folder>.
#   scripts/release.sh build <version>
#       from this checkout's HEAD, with no changes: the box's six programs, the Mac app, the box's
#       packs, then (once signed) KuvoSetup for x64 and ARM64 and the Linux files, built on the PC;
#       then (once signed again) all of it checked and staged in ~/.kuvo-code-build/releases/<version>/release,
#       with files.txt (each file's SHA-256 and size). Where it needs a signature it asks for one
#       (~/.kuvo-code-build/releases/sign-request names the command) and waits. Run again after an
#       interruption, it goes on where it was. On any mismatch nothing is staged, and it says which.
#   scripts/release.sh sign <version>
#       in your own Terminal (Developer ID, notarization credentials and the release key in the
#       login Keychain): signs what the build waits for, and prints what it did.
#   scripts/release.sh publish <version> [--target <public commit>] [--dry-run]
#       --target takes a full public SHA with the build commit’s exact tree.
#       in your own Terminal (gh signed in, the release key): the GitHub release v<version> (a prerelease for
#       a beta; for 0.8.0 and a stable release after it, the latest release), its files checked by downloading
#       them again, and only once it's whole published; then on the `beta` tag the installers, the feeds and
#       install.ps1 and install.sh. Until 0.8.0 it also refreshes v0.7.2's shared Sparkle feed on Latest.
#       Which feeds, under which names, is scripts/release-lanes.mjs's: after 0.8.0,
#       appcast.xml and boxes.json are 0.8.0's for good (pinned in scripts/release-gateway.json), put on each
#       release again, and its own are appcast-current.xml and boxes-current.json (signed as published now).
#       --dry-run says what it would do, and does nothing. It asks for the version, typed. Run again after a
#       failure, it goes on where it was.
#       (--test <folder> --trial <folder>: a test release, published to a stand-in for GitHub on this computer,
#       whose folder holds the gh it's run with.)
#   scripts/release.sh check <version> [--from <address>]
#       the published release, from its links, as a computer sees it.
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
    changed=$(git diff --name-only "$built" "$head" | grep -v -E '^(scripts/release\.sh|scripts/release-check\.mjs|scripts/check-desktop-app\.sh|scripts/desktop-pc/(check-wsl\.sh|check-install\.sh|test-install\.ps1)|docs/.*)$' || true)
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

# The six box programs, from scripts/rust-release.sh: checked there to be each system's and from the commit.
build_rust() {
    rm -rf "$R/rust"
    OUT="$R/rust" ./scripts/rust-release.sh "$VERSION" "$(json "$R/meta.json" bridge)"
    ./scripts/rust-release.sh check "$R/rust/$VERSION/programs" "$COMMIT"
}
programs() { echo "$R/rust/$VERSION/programs/rust-program-$1"; }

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
        RUST_PROGRAMS="$R/rust/$VERSION/programs" OUT="$R/mac/build" BOX_URL="$ADDRESS/download/v$VERSION/box-$VERSION.tar.gz" \
        KUVO_HEAVY_LIMIT="${KUVO_HEAVY_LIMIT:-3h}" ./scripts/heavy.sh mac-build ./scripts/build-desktop-app.sh
    same_checkout 'the Mac app'
    mkdir "$R/mac/helper"
    tar -xzf "$R/mac/build/Kuvo.app/Contents/Resources/box-release/box-$VERSION-aarch64-apple-darwin.tar.gz" -C "$R/mac/helper" "./bin/Kuvo Helper.app"
    grep -aqF "$(printf '%s' "$COMMIT" | cut -c1-12)" "$R/mac/build/Kuvo.app/Contents/MacOS/kuvo" || die "the Mac app wasn't built from $COMMIT."
}

# The packs of the four systems that need no Mac signature: Linux's and Windows's.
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
    KUVO_HEAVY_LIMIT="${KUVO_HEAVY_LIMIT:-3h}" ./scripts/build-desktop-pc.sh --commit "$COMMIT" --out "$R/pc" --box-release "$R/carried/$(pack_target "$target")" "$target"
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
    check_dmg "$dir/Kuvo.dmg" || die "nothing staged: the Mac's disk image isn't right (above)."
    rm -rf "$R/release"
    mv "$dir" "$R/release"
}

# The Mac app as people get it: in the disk image, its version, ID and commit, signed whole, carrying the
# release; a real one with the Developer ID, notarized and stapled.
check_dmg() {
    local dmg=$1 mount app bad=0
    mount=$(mktemp -d "$R/tmp/dmg.XXXXXXXX")
    hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$dmg" >/dev/null || { say "The disk image doesn't open." >&2; return 1; }
    app="$mount/Kuvo.app"
    [[ "$(plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist")" == "$VERSION" ]] || { say "The Mac app isn't $VERSION." >&2; bad=1; }
    [[ "$(plutil -extract CFBundleIdentifier raw -o - "$app/Contents/Info.plist")" == "$APP_ID" ]] || { say "The Mac app isn't $APP_ID." >&2; bad=1; }
    grep -aqF "$(printf '%s' "$COMMIT" | cut -c1-12)" "$app/Contents/MacOS/kuvo" || { say "The Mac app wasn't built from $COMMIT." >&2; bad=1; }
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
    hdiutil detach "$mount" >/dev/null || true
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
    step rust build_rust
    step mac build_mac
    step packs build_packs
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
    if [[ ! -e "$R/done/sign-box" && -e "$R/done/packs" ]]; then stage=box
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
    rm -rf "$work" "$R/signed/carried"
    mkdir -p "$work" "$R/signed/carried"
    # The Mac's two programs for each processor, and Kuvo Helper, with its entitlements.
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        dir="$work/$target"
        mkdir "$dir"
        cp -p "$(programs "$target")/kuvo-box" "$(programs "$target")/kuvo-keeper" "$dir/"
        codesign_program "$id" "$dir/kuvo-box"
        codesign_program "$id" "$dir/kuvo-keeper"
        say "  signed $target's kuvo-box and kuvo-keeper"
    done
    ./scripts/rust-release.sh check-stamp "$R/rust/$VERSION/programs" "$COMMIT" >/dev/null
    local helper="$work/Kuvo Helper.app"
    ditto "$R/mac/helper/bin/Kuvo Helper.app" "$helper"
    local args=(--force --sign "$id" --options runtime --identifier "$APP_ID.box" --entitlements mac/helper/KuvoHelper.entitlements)
    [[ "$id" == - ]] || args+=(--timestamp)
    codesign "${args[@]}" "$helper"
    codesign --verify --strict --deep "$helper"
    local entitlements
    entitlements=$(codesign -d --entitlements - --xml "$helper" 2>/dev/null)
    for name in personal-information.calendars device.audio-input; do
        grep -q "$name" <<< "$entitlements" || die "Kuvo Helper lost its $name entitlement."
    done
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
    local bridge
    bridge=$(json "$R/meta.json" bridge)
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
    rm -rf "$work" "$R/signed/mac"
    mkdir -p "$work" "$R/signed/mac"
    app="$work/Kuvo.app"
    ditto "$R/mac/build/Kuvo.app" "$app"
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
    local source=$1 staged="$R/release/$1" out="$R/published/$1" live
    mkdir -p "$R/published"
    [[ -f "$out" ]] && same_release "$out" "$staged" && return 0
    live=$(live_name boxes)
    # (One a run cut short put on the channel already, or left waiting beside it: kept as it was signed.)
    rm -rf "$R/tmp/waiting"
    mkdir -p "$R/tmp/waiting"
    # (A stable release's own tag, published already, carries it too: its files never change.)
    if curl -fsSL -o "$R/tmp/waiting/live" "$FROM/download/beta/$live" 2>/dev/null && same_release "$R/tmp/waiting/live" "$staged"; then
        cp "$R/tmp/waiting/live" "$out.new"
    elif curl -fsSL -o "$R/tmp/waiting/own" "$FROM/download/v$VERSION/$live" 2>/dev/null && same_release "$R/tmp/waiting/own" "$staged"; then
        cp "$R/tmp/waiting/own" "$out.new"
    elif [[ -n "${PUBLISHING:-}" ]] && "$GH" release download beta --repo "$REPO" --pattern "$live.next" --dir "$R/tmp/waiting" >/dev/null 2>&1 &&
        same_release "$R/tmp/waiting/$live.next" "$staged"; then
        cp "$R/tmp/waiting/$live.next" "$out.new"
    else
        KUVO_BOX_SIGNING_KEY="$(release_key)" node scripts/sign-box.mjs --schedule "$staged" > "$out.new"
    fi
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

# Releases of the repository, as one JSON array (drafts too, which the tag alone doesn't find).
releases_json() { "$GH" api "repos/$REPO/releases?per_page=100" --paginate --slurp; }
# What a release holds: "<name> <size> <sha256 or -> <id>" a line, or nothing where there's no such release;
# its state in RELEASE_STATE (missing, draft or published).
read_release() {
    local tag=$1 out
    out=$(releases_json | node -e '
const all = JSON.parse(require("fs").readFileSync(0, "utf8")).flat();
const release = all.find(one => one.tag_name === process.argv[1]);
if (!release) { console.log("missing\n"); process.exit(0); }
console.log(release.draft ? "draft" : "published");
console.log(release.target_commitish ?? "");
for (const asset of release.assets) console.log(`${asset.name} ${asset.size} ${(asset.digest ?? "").replace(/^sha256:/, "") || "-"} ${asset.id} ${asset.state}`);
' "$tag")
    RELEASE_STATE=$(head -n 1 <<< "$out")
    RELEASE_TARGET=$(sed -n '2p' <<< "$out")
    RELEASE_ASSETS=$(tail -n +3 <<< "$out")
}
asset() { awk -v name="$1" '$1 == name' <<< "$RELEASE_ASSETS"; }
sha_of() { shasum -a 256 "$1" | cut -d' ' -f1; }
size_of() { wc -c < "$1" | tr -d ' '; }

# Downloads a file of a release (a draft's too) and checks it's the bytes given.
downloaded_is() {
    local tag=$1 name=$2 file=$3 got="$R/tmp/download"
    rm -rf "$got"
    mkdir -p "$got"
    "$GH" release download "$tag" --repo "$REPO" --pattern "$name" --dir "$got" >/dev/null 2>&1 || return 1
    [[ "$(sha_of "$got/$name")" == "$(sha_of "$file")" ]]
}
# A tag's list as `whole` reads it, each SHA-256 known: one GitHub doesn't give ("-") is the SHA-256 of
# the file as it downloads now, so nothing is taken as checked that wasn't.
summed() {
    local tag=$1 name size sum id state got="$R/tmp/summed"
    while read -r name size sum id state; do
        [[ -n "$name" ]] || continue
        if [[ "$sum" == - ]]; then
            rm -rf "$got"
            mkdir -p "$got"
            if "$GH" release download "$tag" --repo "$REPO" --pattern "$name" --dir "$got" >/dev/null 2>&1 && [[ -f "$got/$name" ]]; then
                sum=$(sha_of "$got/$name")
            fi
        fi
        echo "$name $size $sum $id $state"
    done <<< "$2"
}

# The public address of a file, as anyone downloads it, gives these bytes (GitHub may take a moment).
public_is() {
    local url=$1 file=$2 try
    for try in 1 2 3 4 5 6; do
        if curl -fsSL --retry 2 -o "$R/tmp/public" "$url" && [[ "$(sha_of "$R/tmp/public")" == "$(sha_of "$file")" ]]; then return 0; fi
        sleep $((try * 5))
    done
    return 1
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
    # The plan and its confirmation can precede this replacement by several uploads.
    check_latest_appcast
    replace_asset v0.7.2 appcast.xml "$R/tmp/legacy.xml"
    local url="$GITHUB/latest/download/appcast.xml"
    public_is "$url" "$R/tmp/legacy.xml" || die "The Macs reading $url aren't getting the merged feed. Run publish again."
}

# After all GitHub changes, a failed verification only needs to read the links again.
verify_publication() {
    phase check
    "$here/release.sh" check "$VERSION" ${TEST:+--test "$TEST"} || die "the published release didn't check (above)."
    date -u +%FT%TZ > "$R/done/publish"
    say "Kuvo $VERSION is published: $GITHUB/tag/v$VERSION"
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
    # Earlier publishers marked a beta uploaded after refreshing only the beta tag.
    if [[ "$LANE" != before || -s "$R/done/latest-appcast" ]]; then
        if [[ -s "$R/done/publish" ]]; then
            say "$VERSION was published and verified. Nothing to do."
            return
        fi
        if [[ -s "$R/done/upload" ]]; then
            verify_publication
            return
        fi
    fi
    preflight
    phase build
    build "$VERSION" ${TEST:+--test "$TEST"} </dev/null
    publish
}

# Validate the destination before starting either a build or a standalone publication.
publication() {
    release_of "$@"
    local dry=0 trial="" i=0 target=""
    while ((i < ${#REST[@]})); do
        case "${REST[$i]}" in
            --target) ((i + 1 < ${#REST[@]})) || usage; target=${REST[$((i + 1))]}; [[ "$target" =~ ^[0-9a-f]{40}$ ]] || usage; i=$((i + 2)) ;;
            --dry-run) dry=1; i=$((i + 1)) ;;
            --trial) ((i + 1 < ${#REST[@]})) || usage; trial=${REST[$((i + 1))]}; i=$((i + 2)) ;;
            *) usage ;;
        esac
    done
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
    COMMIT=$(json "$R/meta.json" commit)
    APP_ID=$(json "$R/meta.json" appId)
    mkdir -p "$R/tmp"
    export TMPDIR="$R/tmp"
    phase release-check
    say "Checking $VERSION as it's staged…"
    node scripts/release-check.mjs "$([[ -n "$trial" ]] && echo listed || echo publishable)" "$R" || die "it isn't publishable (above): nothing was done."
    check_dmg "$R/release/Kuvo.dmg" || die "the Mac's disk image isn't publishable (above): nothing was done."
    check_release_key
    "$GH" auth status >/dev/null 2>&1 || die "gh isn't signed in: gh auth login."
    phase release-target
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
        if [[ -n "$trial" && "$SHIPPING" == 0 ]]; then
            "$GH" api "repos/$REPO/commits/$COMMIT" >/dev/null
        else
            GH="$GH" node scripts/release-target.mjs "$REPO" "$VERSION" "$COMMIT" "$target" || die "Couldn’t verify the public commit. Nothing was published."
        fi
    fi
    phase publish-plan

    local tag="v$VERSION" name kind source plan=() stable=0 what="a beta"
    [[ "$VERSION" == *-beta.* ]] || { stable=1; what="the latest release"; }
    PLAN="$R/tmp/plan.json"
    lanes plan "$VERSION" "$R/release/files.txt" > "$PLAN" || die "no plan for $VERSION (above): nothing was done."
    FROM=$GITHUB
    PUBLISHING=1
    # (After 0.8.0, its pinned feeds go on every release: without the pins, nothing is published.)
    if [[ "$LANE" == after ]] && ! node --input-type=module -e 'import { gatewayPins } from "./scripts/release-lanes.mjs"; process.exit(gatewayPins() ? 0 : 1)'; then
        die "0.8.0's appcast.xml and boxes.json aren't pinned in scripts/release-gateway.json: nothing after 0.8.0 is published before. Nothing was done."
    fi
    read_release "$tag"
    local own_state=$RELEASE_STATE own_assets=$RELEASE_ASSETS
    if [[ "$own_state" == draft && -z "$trial" && "$RELEASE_TARGET" != "$target" ]]; then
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
                    plan+=("upload $name to $tag ($(size_of "$R/release/$source") bytes), and download it again to check it")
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
    [[ "$own_state" == published ]] || plan+=("check $tag holds every file it should, then publish it as $what, and check each file at its public address")
    read_release beta
    local beta_state=$RELEASE_STATE
    # (Never a version older than the one the beta channel has: its computers wouldn't take it, and
    # install.sh and install.ps1 would put the older one on new computers.)
    # Every file that says it is read, the frozen 0.8.0 ones and the live ones (a publish that stopped between
    # them leaves them apart); one that's there but can't be read stops it. A stable release after 0.8.0 reads
    # the latest release's live feed too.
    local said where said_on=()
    if [[ "$beta_state" == published ]]; then
        for said in boxes.json appcast.xml boxes-current.json appcast-current.xml; do
            [[ -z "$(asset "$said")" ]] || said_on+=("$GITHUB/download/beta/$said")
        done
    fi
    if ((stable)) && [[ "$LANE" == after ]]; then
        said_on+=("$GITHUB/latest/download/boxes-current.json" "$GITHUB/latest/download/appcast-current.xml")
    fi
    for where in ${said_on[@]+"${said_on[@]}"}; do
        said=${where##*/}
        curl -fsSL -o "$R/tmp/now-$said" "$where" ||
            die "$where can't be read, so it isn't known which version it has: run publish again. Nothing was done."
        node --input-type=module - "$R/tmp/now-$said" "$VERSION" <<'EOF' || die "$where has a newer release than $VERSION. Nothing was done."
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
    plan+=("check the beta tag holds every file it should, and the release from its links, as a computer sees it")
    say ""
    say "Publishing Kuvo $VERSION (built from $COMMIT, tag at $target) on github.com/$REPO:"
    local i=1
    for line in "${plan[@]}"; do say "  $i. $line"; i=$((i + 1)); done
    if ((dry)); then say "(A dry run: nothing was done.)"; return 0; fi
    phase publish
    local typed
    printf '\nType the version (%s) to publish it: ' "$VERSION"
    if [[ -n "$trial" ]]; then read -r typed; else read -r typed < /dev/tty; fi
    [[ "$typed" == "$VERSION" ]] || die "that isn't $VERSION: nothing was done."

    mkdir -p "$R/published"
    echo "$target" > "$R/published/target.new"
    mv "$R/published/target.new" "$R/published/target"

    # Every file as it goes up: the manifest signed as published now, 0.8.0's frozen feeds checked.
    prepare_files

    # 1. The release's own tag, as a draft no one sees, until every file is there and checked.
    if [[ "$own_state" == missing ]]; then
        local kind_flag=(--prerelease) notes
        ((stable)) && kind_flag=(--latest=false)
        notes=$(lanes notes "$VERSION")
        "$GH" release create "$tag" --repo "$REPO" --draft "${kind_flag[@]}" --target "$target" --title "Kuvo $VERSION" \
            --notes "$notes" >/dev/null
        own_state=draft
    fi
    if [[ "$own_state" == draft ]]; then
        while read -r name _ _; do
            local file="$R/out/own/$name"
            read_release "$tag"
            line=$(asset "$name")
            # (GitHub gives most files' SHA-256; one it doesn't is checked by downloading it.)
            if [[ -n "$line" && "$(awk '{print $3}' <<< "$line")" =~ ^($(sha_of "$file")|-)$ ]] && downloaded_is "$tag" "$name" "$file"; then
                say "✓ $name is on $tag"; continue
            fi
            [[ -z "$line" ]] || "$GH" release delete-asset "$tag" "$name" --repo "$REPO" --yes >/dev/null
            "$GH" release upload "$tag" "$file" --repo "$REPO" >/dev/null || die "$name couldn't be uploaded: run publish again."
            downloaded_is "$tag" "$name" "$file" || die "$name, downloaded again, isn't the file: run publish again."
            say "✓ uploaded $name to $tag, and checked it"
        done < <(lanes entries "$PLAN" own)
        # (Never published short of a file: a stable release becomes what every computer reads.)
        read_release "$tag"
        summed "$tag" "$RELEASE_ASSETS" | lanes whole "$PLAN" own "$R/out/own" || die "$tag isn't whole (above), so it isn't published: run publish again."
        if ((stable)); then "$GH" release edit "$tag" --repo "$REPO" --draft=false --prerelease=false --latest >/dev/null
        else "$GH" release edit "$tag" --repo "$REPO" --draft=false --prerelease --latest=false >/dev/null; fi
        say "✓ published $tag as $what"
    else
        summed "$tag" "$own_assets" | lanes whole "$PLAN" own "$R/out/own" || die "$tag is published, but not whole (above): a published release's files never change. Nothing on beta was changed."
    fi
    while read -r name _ _; do
        public_is "$GITHUB/download/$tag/$name" "$R/out/own/$name" || die "$GITHUB/download/$tag/$name isn't the file: nothing on beta was changed. Run publish again."
    done < <(lanes entries "$PLAN" own)
    say "✓ every file of $tag, downloaded from its public address, is the one it should be"
    if [[ "$LANE" == stone ]]; then
        lanes pins "$R/out/own/appcast.xml" "$R/out/own/boxes.json" > "$R/release-gateway.json"
        if [[ -n "$TEST" ]]; then cp "$R/release-gateway.json" "$TEST/release-gateway.json"
        else say "0.8.0's feeds, as every release after it carries them: cp '$R/release-gateway.json' scripts/release-gateway.json, then commit it."; fi
    fi

    # 2. The beta tag's files, each in one rename: the installers, the frozen feeds, the live ones, install.ps1 and install.sh last.
    if [[ "$beta_state" == missing ]]; then
        "$GH" release create beta --repo "$REPO" --prerelease --latest=false --target "$target" --title "Kuvo beta" \
            --notes "The beta channel: its newest release's files. Each version's own are on its tag." >/dev/null
    fi
    while read -r name _ _; do replace_asset beta "$name" "$R/out/channel/$name"; done < <(lanes entries "$PLAN" channel)
    read_release beta
    summed beta "$RELEASE_ASSETS" | lanes whole "$PLAN" channel "$R/out/channel" || die "the beta tag isn't whole (above): run publish again."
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
# Cut short there all the same, the file is missing until publish is run again.)
replace_asset() {
    local tag=$1 name=$2 file=$3 line id
    local next="$name.next"
    read_release "$tag"
    line=$(asset "$name")
    if [[ "$tag" != beta ]]; then
        [[ "$tag" == v0.7.2 && "$name" == appcast.xml && "$LANE" == before &&
           "${line:-$(asset "$next")}" == "$LEGACY_SOURCE" ]] || die "The shared feed changed. Run publish again."
    fi
    if [[ -n "$line" && "$(awk '{print $3}' <<< "$line")" == "$(sha_of "$file")" ]]; then say "✓ $name on $tag is the one"; return; fi
    # (Cut short between the delete and the rename before: the one waiting beside it, checked, goes in place now.)
    if [[ -z "$line" && -n "$(asset "$next")" ]] && downloaded_is "$tag" "$next" "$file"; then
        rename_asset "$tag" "$(asset "$next" | awk '{print $4}')" "$name" "$file"
        return
    fi
    [[ "$tag" == beta || -n "$line" ]] || die "Couldn't verify the waiting feed on $tag. Run publish again."
    [[ -z "$(asset "$next")" ]] || "$GH" release delete-asset "$tag" "$next" --repo "$REPO" --yes >/dev/null
    mkdir -p "$R/tmp/next"
    copy "$file" "$R/tmp/next/$next"
    "$GH" release upload "$tag" "$R/tmp/next/$next" --repo "$REPO" >/dev/null || die "$name couldn't be uploaded to $tag: run publish again."
    downloaded_is "$tag" "$next" "$file" || die "$name, downloaded again from $tag, isn't the file: run publish again."
    read_release "$tag"
    id=$(asset "$next" | awk '{print $4}')
    [[ "$id" =~ ^[0-9]+$ ]] || die "$next isn't listed on $tag yet: run publish again (the one there is as it was)."
    [[ "$tag" == beta || "$(asset "$name")" == "$line" ]] || die "The shared feed changed. Run publish again."
    trap '' INT TERM HUP
    if [[ -n "$line" ]] && ! "$GH" release delete-asset "$tag" "$name" --repo "$REPO" --yes >/dev/null; then
        trap 'exit 130' INT TERM HUP
        die "the $name there couldn't be deleted to make way: run publish again (it's as it was)."
    fi
    rename_asset "$tag" "$id" "$name" "$file"
}
# The file waiting as asset <id> renamed <name>, tried again before it gives up; then checked at its address.
rename_asset() {
    local tag=$1 id=$2 name=$3 file=$4 try renamed=0
    trap '' INT TERM HUP
    for try in 1 2 3 4 5 6; do
        if "$GH" api -X PATCH "repos/$REPO/releases/assets/$id" -f name="$name" >/dev/null; then renamed=1; break; fi
        sleep $((try * 2))
    done
    trap 'exit 130' INT TERM HUP
    ((renamed)) || die "$name.next couldn't be put in place of $name: run publish again."
    public_is "$GITHUB/download/$tag/$name" "$file" || die "$GITHUB/download/$tag/$name isn't the file: run publish again."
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
    for name in rust mac packs sign-box carried pc-windows-x64 pc-windows-arm64 pc-linux-x64 pc-linux-arm64 install-sh pc-checked sign-apps assemble latest-appcast upload publish; do
        [[ "$name" != latest-appcast || "$LANE" == before ]] || continue
        if [[ -e "$R/done/$name" ]]; then say "  ✓ $name  $(cat "$R/done/$name")"; else say "  · $name"; fi
    done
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
    [[ -z "${PUBLISH_LOCK:-}" ]] || rm -f "$PUBLISH_LOCK"
    [[ -z "${BUILD_LOCK:-}" ]] || rm -f "$BUILD_LOCK"
    [[ -z "${SHIP_LOCK:-}" ]] || rm -f "$SHIP_LOCK"
    if ((SHIPPING && status)); then
        printf 'Stopped at %s. Resume with %s\n' "$PHASE" "$RESUME" >&2
    fi
}
case "${1:-}" in
    ship|build|publish)
        PHASE=arguments BUILD_LOCK="" SHIP_LOCK="" PUBLISH_LOCK=""
        trap finish_release EXIT
        trap 'exit 130' INT TERM HUP ;;
esac
case "${1:-}" in
    ship) [[ $# -ge 2 ]] || usage
        SHIPPING=1
        printf -v RESUME '%q ' scripts/release.sh "$@"
        shift
        publication "$@" ;;
    build) shift; [[ $# -ge 1 ]] || usage; build "$@" ;;
    sign) shift; [[ $# -ge 1 ]] || usage; sign "$@" ;;
    publish) shift; [[ $# -ge 1 ]] || usage; publication "$@" ;;
    check) shift; [[ $# -ge 1 ]] || usage; check "$@" ;;
    status) shift; [[ $# -ge 1 ]] || usage; status "$@" ;;
    test-keys) shift; test_keys "$@" ;;
    site) shift; [[ $# -ge 1 ]] || usage; site "$@" ;;
    *) usage ;;
esac
