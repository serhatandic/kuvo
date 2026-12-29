#!/bin/sh
# The Rust box's six programs for a release, built on this Mac from one commit, checked, and staged
# where scripts/private-feed.sh build takes them. Nothing is published.
#
#   scripts/rust-release.sh <version> <bridge>
#       builds kuvo-box for aarch64-apple-darwin, x86_64-apple-darwin, x86_64-unknown-linux-musl,
#       aarch64-unknown-linux-musl, x86_64-pc-windows-gnullvm and aarch64-pc-windows-gnullvm (each
#       with kuvo-starter.exe and libunwind.dll) from this checkout's HEAD, which has no changes, in one Cargo run
#       in the box's lane; checks every program is the target's and carries HEAD's commit (scripts/stamp-programs.py writes it in);
#       self-tests the ones this Mac runs; and stages them, with the TypeScript bridge (<bridge>: a
#       folder with its signed boxes.json and the pack it names, checked), in
#       $OUT/<version>/{programs,bridge}, beside built-from (the commit and each file's sha256).
#       On any mismatch nothing is staged. A version staged already is never replaced.
#   scripts/rust-release.sh prebuild
#       only the building, ahead of a release, in this checkout: nothing is staged, and no version or
#       commit is needed. A release from the same checkout then compiles only what changed since: with
#       the same source, whatever its commit is, nothing.
#       Either one, stopped or failed, goes on where it was when it's run again.
#   scripts/rust-release.sh check <programs> <commit> [version]
#       the check alone, on a programs folder (rust-program-<target>/…).
#   scripts/rust-release.sh check-stamp <programs> <commit> [version]
#       verifies all six boxes and their keepers are stamped with that commit (and that version),
#       before anything is signed or a private feed packages them, and that the boxes take
#       Marketplace lists with the key pinned here (scripts/marketplace-pin.sh), not the test key.
#   scripts/rust-release.sh dry-run <bridge>
#       the proof: a release staged in a temporary folder, its check, and the check refusing a
#       program from another commit and one for another system. All of it goes when it ends.
#
#   scripts/rust-release.sh fetch-tools
#       fetches only missing default cross-compilers, checking their pinned SHA-256.
#
#   BUILD_HOME        absolute path to developer files, outside the running box (default ~/.kuvo-code-build)
#   OUT               where releases are staged (default ~/.kuvo-code-build/rust-release)
#   LLVM_MINGW        existing llvm-mingw override for both Windows targets (default ~/.kuvo-code-build/tools/llvm-mingw-20261117-ucrt-macos-universal)
#   ZIG               existing zig override, whose cc builds the Linux programs' C (default ~/.kuvo-code-build/tools/ziglang/zig);
#                     they link with the toolchain's rust-lld
#   CARGO_BUILD_JOBS  Cargo parallel jobs for the release build (default 12: the large crates and the final
#                     links take turns by memory, scripts/rustc-in-turn.sh, and one that waits holds a job)
#   KUVO_BIG_TURNS    the folder those turns are taken in (default in Cargo's target folder), to share with
#                     another build beside this one
#   KUVO_HEAVY_LIMIT  heavy.sh lane time limit of the build (default 5h)
#
# Self-tests: the Apple silicon program here; the Intel Mac one where Rosetta is installed. The
# Linux and Windows programs aren't run here: say so, and they're run where they run (a lokum
# container, the PC) before the release goes out.
set -eu
umask 022
SELF=$(cd "$(dirname "$0")" && pwd -P)/$(basename "$0")
cd "$(dirname "$SELF")/.."

TARGETS="aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm"
BUILD_HOME="${BUILD_HOME:-$HOME/.kuvo-code-build}"
OUT="${OUT:-$BUILD_HOME/rust-release}"
LLVM_VERSION=20261117
LLVM_NAME="llvm-mingw-$LLVM_VERSION-ucrt-macos-universal"
ZIG_VERSION=0.17.1
ZIG_NAME="zig-aarch64-macos-$ZIG_VERSION"
LLVM_DEFAULT="$BUILD_HOME/tools/$LLVM_NAME"
ZIG_DEFAULT="$BUILD_HOME/tools/ziglang/zig"
LLVM_MINGW="${LLVM_MINGW:-$LLVM_DEFAULT}"
ZIG="${ZIG:-$ZIG_DEFAULT}"

say() { printf '%s\n' "$*"; }
die() { printf 'rust-release: %s\n' "$*" >&2; exit 1; }
case "$BUILD_HOME" in /*) ;; *) die "BUILD_HOME must be an absolute path." ;; esac

# The files a target's program is, as scripts/build-desktop-app.sh takes them.
files_of() { case "$1" in *-windows-*) echo "kuvo-box.exe kuvo-keeper.exe kuvo-starter.exe libunwind.dll" ;; *) echo "kuvo-box kuvo-keeper" ;; esac; }
programs_of() { case "$1" in *-windows-*) echo "kuvo-box.exe kuvo-keeper.exe" ;; *) echo "kuvo-box kuvo-keeper" ;; esac; }

# What `file` says a target's program is.
kind_of() {
    case "$1" in
        aarch64-apple-darwin) echo "Mach-O 64-bit executable arm64" ;;
        x86_64-apple-darwin) echo "Mach-O 64-bit executable x86_64" ;;
        x86_64-unknown-linux-musl) echo "ELF 64-bit LSB*x86-64*static*" ;;
        aarch64-unknown-linux-musl) echo "ELF 64-bit LSB*ARM aarch64*static*" ;;
        x86_64-pc-windows-gnullvm) echo "PE32+ executable*x86-64*" ;;
        aarch64-pc-windows-gnullvm) echo "PE32+ executable*Aarch64*" ;;
    esac
}

# The same check for the standalone release and the private feed that packages it.
check_stamp() {
    programs=$1 commit=$2 stamp_version=${3:--}
    printf '%s' "$commit" | grep -Eq '^[0-9a-f]{40}$' || die "a commit is its 40 hex digits."
    short=$(printf '%s' "$commit" | cut -c1-12)
    bad=0
    for target in $TARGETS; do
        for name in $(programs_of "$target"); do
            program="$programs/rust-program-$target/$name"
            if [ ! -s "$program" ] || ! python3 -I scripts/stamp-programs.py check "$commit" "$stamp_version" "$program"; then
                say "$target: $name isn't stamped as built from $short${3:+, for $3}." >&2
                bad=1
            fi
            case "$name" in kuvo-box*) ./scripts/marketplace-pin.sh check "$program" || bad=1 ;; esac
        done
    done
    [ "$bad" = 0 ]
}

# Every target's program is there, for its system, and stamped with the commit, and the version where
# it's given (scripts/stamp-programs.py: one stamped for another, or not at all, isn't).
check() {
    programs=$1 commit=$2 release_version=${3:-}
    printf '%s' "$commit" | grep -Eq '^[0-9a-f]{40}$' || die "a commit is its 40 hex digits: $commit"
    short=$(printf '%s' "$commit" | cut -c1-12)
    bad=0
    for target in $TARGETS; do
        for name in $(files_of "$target"); do
            [ -s "$programs/rust-program-$target/$name" ] || { say "$target: no $name." >&2; bad=1; }
        done
        # (Every file: a Windows target's runtime and starter are its CPU's too.)
        for name in $(files_of "$target"); do
            program="$programs/rust-program-$target/$name"
            [ -s "$program" ] || continue
            kind=$(file -b "$program")
            # shellcheck disable=SC2254 # (The kind is a pattern.)
            case "$kind" in $(kind_of "$target")) ;; *) say "$target: $name is for another system ($kind)." >&2; bad=1; continue ;; esac
            # (Stripped: a few hundred names are left of some 400,000. On a failed strip Cargo only warns.)
            case "$target" in
                *-apple-darwin) [ "$(nm "$program" 2>/dev/null | wc -l)" -lt 5000 ] || kind="not stripped" ;;
            esac
            case "$kind" in *"not stripped"*) say "$target: $name still has its symbols: its strip failed (Cargo's warning says why)." >&2; bad=1 ;; esac
        done
    done
    [ "$bad" = 0 ] || return 1
    check_stamp "$programs" "$commit" "$release_version" || return 1
    say "All six programs are for their systems and were built from $short."
}

# COMPAT(2027-03-11): Stage the signed transition pack until the last supported returning release can read native packs.
# The TypeScript bridge: a signed release that isn't a Rust one, and the pack it names, beside it.
check_bridge() {
    node --input-type=module - "$1" "$2" <<'EOF'
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { newerVersion } from "./scripts/release-version.mjs";
const folder = process.argv[2];
const signed = JSON.parse(fs.readFileSync(path.join(folder, "boxes.json")));
const bytes = Buffer.from(signed.manifest, "base64");
const publicKey = crypto.createPublicKey({ type: "spki", format: "der",
  key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), Buffer.from(signed.key, "base64url")]) });
if (!crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), publicKey, Buffer.from(signed.signature, "base64")))
  throw new Error("Invalid bridge signature");
const manifest = JSON.parse(bytes);
const name = path.posix.basename(new URL(manifest.pack.url).pathname);
if (manifest.kuvo !== "box/1" || manifest.launch === "rust" || manifest.spreads !== true ||
    !newerVersion(process.argv[3], manifest.version) || name !== `box-${manifest.version}.tar.gz`)
  throw new Error("The bridge must be a shareable TypeScript release.");
const data = fs.readFileSync(path.join(folder, name));
if (crypto.createHash("sha256").update(data).digest("hex") !== manifest.pack.sha256 || data.length !== manifest.pack.size)
  throw new Error("The bridge pack doesn't match its signed manifest.");
console.log(manifest.version, name);
EOF
}

# Download beside the destination, not into the running box's temporary folder. Publish only
# a verified, extracted directory, by a rename on the same filesystem.
fetch_tool() (
    url=$1 sha=$2 name=$3 destination=$4 executable=$5
    [ ! -e "$destination" ] && [ ! -L "$destination" ] ||
        die "incomplete tool at $destination; move it aside before fetching."
    mkdir -p "$(dirname "$destination")"
    staging=$(mktemp -d "$(dirname "$destination")/.download.XXXXXXXX")
    trap 'rm -rf "$staging"' EXIT
    trap 'exit 130' INT TERM HUP
    say "Fetching $name"
    curl -fL --retry 2 -o "$staging/archive.tar.xz" "$url"
    (cd "$staging" && printf '%s  archive.tar.xz\n' "$sha" | shasum -a 256 -c)
    tar -xf "$staging/archive.tar.xz" -C "$staging"
    [ -x "$staging/$name/$executable" ] || die "$name has no $executable."
    # mv would move into an existing directory if another fetch won the race. Rename never does.
    python3 -I -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$staging/$name" "$destination"
)

fetch_tools() {
    [ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] ||
        die "the release tools are for a Mac with Apple silicon."
    if [ ! -x "$ZIG" ]; then
        [ "$ZIG" = "$ZIG_DEFAULT" ] || die "no zig at $ZIG (ZIG override)."
        fetch_tool "https://ziglang.org/download/$ZIG_VERSION/$ZIG_NAME.tar.xz" \
            75f1bc7a1e9852f17ec9a0c1895f767c4ec56d46bc8a834920eece1d0359dd8d \
            "$ZIG_NAME" "$(dirname "$ZIG")" zig
    fi
    if [ "$ZIG" = "$ZIG_DEFAULT" ] && [ "$("$ZIG" version)" != "$ZIG_VERSION" ]; then
        die "zig at $ZIG is not $ZIG_VERSION; move its folder aside before fetching."
    fi
    if [ ! -x "$LLVM_MINGW/bin/x86_64-w64-mingw32-clang" ] || [ ! -x "$LLVM_MINGW/bin/aarch64-w64-mingw32-clang" ]; then
        [ "$LLVM_MINGW" = "$LLVM_DEFAULT" ] || die "no llvm-mingw at $LLVM_MINGW (LLVM_MINGW override)."
        fetch_tool "https://github.com/mstorsjo/llvm-mingw/releases/download/$LLVM_VERSION/$LLVM_NAME.tar.xz" \
            98d340bbb8d46b09ad6886ffba88bd9d5415e131c316de48e6bd7647377446aa \
            "$LLVM_NAME" "$LLVM_MINGW" bin/x86_64-w64-mingw32-clang
    fi
}

sh_quote() {
    printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

# Write an executable wrapper atomically so concurrent runs never read a partial file
# and an unchanged wrapper keeps its file untouched.
write_wrapper() (
    wrapper_dest=$1
    shift
    tmp=$(mktemp "$(dirname "$wrapper_dest")/.$(basename "$wrapper_dest").XXXXXXXX")
    trap 'rm -f "$tmp"' EXIT
    trap 'exit 130' INT TERM HUP
    # shellcheck disable=SC2059 # (Callers pass a printf format string and its arguments.)
    printf "$@" >"$tmp"
    if [ -f "$wrapper_dest" ] && [ ! -L "$wrapper_dest" ] && [ -x "$wrapper_dest" ] && cmp -s "$tmp" "$wrapper_dest"; then
        exit 0
    fi
    chmod 755 "$tmp"
    mv -f "$tmp" "$wrapper_dest"
)

# The C compilers and linkers each target is built with, through wrappers in $1.
toolchain() {
    tools=$1
    fetch_tools
    sysroot=$(cd box && rustc --print sysroot)
    lld="$sysroot/lib/rustlib/aarch64-apple-darwin/bin/rust-lld"
    [ -x "$lld" ] || die "the toolchain has no rust-lld ($lld)."
    mkdir -p "$tools/lld"
    tools=$(cd "$tools" && pwd -P)
    # (rust-lld finds the toolchain's LLVM only with its lib folder named: set here, since macOS
    # drops DYLD_ variables on the way through /bin/sh. Named rust-lld, rustc gives it its flavor.)
    write_wrapper "$tools/lld/rust-lld" \
        '#!/bin/sh\nexport DYLD_LIBRARY_PATH=%s\nexec %s "$@"\n' \
        "$(sh_quote "$sysroot/lib")" "$(sh_quote "$lld")"
    for arch in x86_64 aarch64; do
        # shellcheck disable=SC2016 # (The wrapper script expands $arg and "$@" when run.)
        write_wrapper "$tools/$arch-musl-cc" \
            '#!/bin/sh\nexport ZIG_GLOBAL_CACHE_DIR=%s\nfor arg; do shift; case "$arg" in --target=*) ;; *) set -- "$@" "$arg" ;; esac; done\nexec %s cc -target %s-linux-musl "$@"\n' \
            "$(sh_quote "$tools/zig-cache")" "$(sh_quote "$ZIG")" "$arch"
    done
    write_wrapper "$tools/musl-ar" \
        '#!/bin/sh\nexport ZIG_GLOBAL_CACHE_DIR=%s\nexec %s ar "$@"\n' \
        "$(sh_quote "$tools/zig-cache")" "$(sh_quote "$ZIG")"
    for arch in x86_64 aarch64; do
        upper=$(printf '%s' "$arch" | tr '[:lower:]' '[:upper:]')
        export "CC_${arch}_unknown_linux_musl=$tools/$arch-musl-cc" "AR_${arch}_unknown_linux_musl=$tools/musl-ar"
        export "CFLAGS_${arch}_unknown_linux_musl=-fno-sanitize=all"
        export "CARGO_TARGET_${upper}_UNKNOWN_LINUX_MUSL_LINKER=$tools/lld/rust-lld"
        export "CARGO_TARGET_${upper}_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-C linker-flavor=ld.lld"
    done
    for arch in x86_64 aarch64; do
        upper=$(printf '%s' "$arch" | tr '[:lower:]' '[:upper:]')
        export "CC_${arch}_pc_windows_gnullvm=$LLVM_MINGW/bin/$arch-w64-mingw32-clang" "AR_${arch}_pc_windows_gnullvm=$LLVM_MINGW/bin/llvm-ar"
        export "CARGO_TARGET_${upper}_PC_WINDOWS_GNULLVM_LINKER=$LLVM_MINGW/bin/$arch-w64-mingw32-clang"
    done
    # On Arm, LLVM ends with a pass over the whole program (the machine outliner) that keeps every
    # function's machine code in memory until then: the keeper's link peaks at 1.2 GB with it and 0.8
    # without. It only looks at code built for the smallest size (opt-level z), and ours isn't, so
    # without it the program is the same but for a few bytes of the standard library.
    outliner="-C llvm-args=-enable-machine-outliner=never"
    export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="$outliner" CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_RUSTFLAGS="$outliner"
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="$CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS $outliner"
    # (Each target's flags are its own, as above: none from the caller's environment.)
    unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
    # (The Macs' as the release's: from macOS 13.)
    export MACOSX_DEPLOYMENT_TARGET=13.0
}

clean_checkout() {
    [ -z "$(git status --porcelain --untracked-files=no)" ]
}

# What every build of the six needs in its environment, and Cargo's folder ($target_dir).
prepare() {
    # Cargo may start the shared sccache server, which keeps its initial TMPDIR for every
    # later build on this Mac. Use the user's persistent system temporary folder, never
    # $work (deleted on exit) or Kuvo's ephemeral agent TMPDIR.
    cargo_tmp=$(/usr/bin/getconf DARWIN_USER_TEMP_DIR 2>/dev/null || true)
    if [ -z "$cargo_tmp" ] || [ ! -d "$cargo_tmp" ]; then
        cargo_tmp=/tmp
    fi
    export TMPDIR="$cargo_tmp"
    PATH="$(printf '%s\n' "$HOME"/.kuvo-code/tools/*/bin | tr '\n' ':')$PATH"
    export PATH
    toolchain "$BUILD_HOME/tools/rust-release-wrappers"
    target_dir=$(cd box && cargo metadata --format-version 1 --no-deps --locked | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
    # The large crates and final links take turns by memory, and everything still compiles through
    # the wrapper Cargo is set up with (sccache).
    KUVO_RUSTC_NEXT=$(./scripts/sccache-server.sh wrapper)
    KUVO_BIG_TURNS="${KUVO_BIG_TURNS:-$target_dir/turns}"
    RUSTC_WRAPPER="$PWD/scripts/rustc-in-turn.sh"
    mkdir -p "$KUVO_BIG_TURNS"
    export KUVO_RUSTC_NEXT KUVO_BIG_TURNS RUSTC_WRAPPER
}

# Builds the six in one Cargo run, so that one system's crates compile beside another's final link.
# heavy.sh gives a release the box's lane before builds that wait, and alone.
build_all() {
    head=$(git rev-parse HEAD)
    starts="$target_dir/release-starts.json"
    KUVO_FAILED_COMPILES="$KUVO_BIG_TURNS/failed.$$"
    KUVO_BUILD_ORDER=$TARGETS
    export KUVO_FAILED_COMPILES KUVO_BUILD_ORDER
    said="$KUVO_BIG_TURNS/said.$$"
    rm -f "$KUVO_FAILED_COMPILES"
    # (What a killed run left.)
    find "$KUVO_BIG_TURNS" \( -name 'said.*' -o -name 'failed.*' \) -mtime +1 -delete
    python3 -I scripts/linked-programs.py begin "$starts" . || die "nothing was built."
    # shellcheck disable=SC2046 # Each target triple is a separate argument.
    {
        answer=0
        CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-12}" KUVO_HEAVY_LIMIT="${KUVO_HEAVY_LIMIT:-5h}" \
            KUVO_RELEASE_BUILD=1 CARGO_INCREMENTAL=0 \
            ./scripts/cargo-box.sh build --locked --release -p kuvo-box --bin kuvo-box --bin kuvo-starter \
                -p kuvo_keeper --bin kuvo-keeper $(printf -- '--target %s ' $TARGETS) 2>&1 || answer=$?
        echo "$answer" >"$said.answer"
    } | tee "$said" >&2
    answer=$(cat "$said.answer")
    [ "$answer" = 0 ] || say_failure "$said" >&2
    rm -f "$said" "$said.answer" "$KUVO_FAILED_COMPILES"
    [ "$answer" = 0 ] || exit "$answer"
    if [ "$(git rev-parse HEAD)" != "$head" ] || ! clean_checkout; then
        die "the checkout changed while it built: nothing staged."
    fi
    set --
    for target in $TARGETS; do
        for name in $(programs_of "$target"); do set -- "$@" "$target_dir/$target/release/$name"; done
    done
    python3 -I scripts/linked-programs.py check "$starts" . "$@" || die "nothing staged."
}

# Which compile failed, for which system, and its error again: Cargo names no system, and what else
# was compiling goes on for minutes after it.
say_failure() {
    say ""
    if [ -s "$KUVO_FAILED_COMPILES" ]; then
        while read -r failed; do say "rust-release: $failed didn't compile."; done <"$KUVO_FAILED_COMPILES"
    else
        say "rust-release: the six programs weren't built."
    fi
    awk '/^error/ { on = 1 } on && lines++ < 60 { print } on && /could not compile/ { exit }' "$1"
}

# Copies the six into the private staging folder ($programs), and writes the release's stamp into them.
stage_all() {
    for target in $TARGETS; do
        mkdir -p "$programs/rust-program-$target"
        built="$target_dir/$target/release"
        case "$target" in
            *-windows-*)
                cp "$built/kuvo-box.exe" "$built/kuvo-keeper.exe" "$built/kuvo-starter.exe" "$programs/rust-program-$target/"
                cp "$LLVM_MINGW/${target%%-*}-w64-mingw32/bin/libunwind.dll" "$programs/rust-program-$target/"
                ;;
            *) cp "$built/kuvo-box" "$built/kuvo-keeper" "$programs/rust-program-$target/" ;;
        esac
        # (The copies: Cargo's own stay as linked, for the next release of the same source.)
        for name in $(programs_of "$target"); do
            python3 -I scripts/stamp-programs.py "$commit" "$version" "$programs/rust-program-$target/$name"
        done
    done
}

prebuild() {
    ./scripts/marketplace-pin.sh >/dev/null || die "nothing was built."
    clean_checkout || die "this checkout has changes not committed: a release is built from one commit."
    [ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || die "the six programs are built on a Mac with Apple silicon."
    mkdir -p "$BUILD_HOME"
    prepare
    build_all
    say "Built ahead in $target_dir, from $(git rev-parse HEAD). Nothing is staged."
}

release() {
    version=$1 bridge=$2
    printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$' || die "not a release's version: $version"
    ./scripts/marketplace-pin.sh >/dev/null || die "nothing was built."
    [ -d "$bridge" ] || die "no bridge folder at $bridge."
    bridge=$(cd "$bridge" && pwd -P)
    clean_checkout || die "this checkout has changes not committed: a release is built from one commit."
    # (release.sh going on with a release it started names the commit that's from: only its own scripts changed since.)
    head=$(git rev-parse HEAD)
    commit=${RELEASE_COMMIT:-$head}
    dest="$OUT/$version"
    [ ! -e "$dest" ] || die "$dest is there already: a staged release is never replaced."
    bridge_says=$(check_bridge "$bridge" "$version")
    say "Building the Rust release $version from $commit, with the ${bridge_says% *} bridge."
    [ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || die "the six programs are built on a Mac with Apple silicon."

    mkdir -p "$BUILD_HOME"
    work=$(mktemp -d "$BUILD_HOME/.release.XXXXXXXX")
    work=$(cd "$work" && pwd -P)
    trap 'rm -rf "$work" "$dest.partial"' EXIT
    trap 'exit 130' INT TERM HUP
    prepare
    clean_checkout || die "building the generated files changed the checkout: commit them first."

    programs="$work/programs"
    build_all
    stage_all
    check "$programs" "$commit" "$version" || die "nothing staged: a program isn't what the release needs."

    selftest() { [ "$("$@" selftest)" = ok ] || die "$1 failed its self-test: nothing staged."; }
    selftest "$programs/rust-program-aarch64-apple-darwin/kuvo-box"
    stamp=$("$programs/rust-program-aarch64-apple-darwin/kuvo-keeper" --build-stamp)
    [ "$stamp" = "$(printf '%s' "$commit" | cut -c1-12)" ] || die "the keeper reads the stamp as $stamp: nothing staged."
    say "aarch64-apple-darwin: self-test ok."
    if arch -x86_64 /usr/bin/true 2>/dev/null; then
        selftest arch -x86_64 "$programs/rust-program-x86_64-apple-darwin/kuvo-box"
        say "x86_64-apple-darwin: self-test ok, under Rosetta."
    else
        say "x86_64-apple-darwin: not run here (no Rosetta)."
    fi
    say "Linux and Windows: not run here. Before the release goes out: the Linux programs in a lokum container, the Windows x64 one on the PC (no ARM64 Windows computer runs its one yet)."

    # Staged whole or not at all.
    mkdir -p "$OUT"
    mkdir "$dest.partial"
    cp -Rp "$programs" "$dest.partial/programs"
    mkdir "$dest.partial/bridge"
    cp -p "$bridge/boxes.json" "$bridge/${bridge_says#* }" "$dest.partial/bridge/"
    {
        printf 'commit %s\n' "$commit"
        (cd "$dest.partial" && find programs bridge -type f | LC_ALL=C sort | xargs shasum -a 256)
    } >"$dest.partial/built-from"
    check "$dest.partial/programs" "$commit" "$version" >/dev/null || die "the staged copy doesn't check: nothing staged."
    mv "$dest.partial" "$dest"
    say "Staged in $dest: scripts/private-feed.sh build $version takes it."
}

dry_run() {
    bridge=$1
    mkdir -p "$BUILD_HOME"
    test_dir=$(mktemp -d "$BUILD_HOME/.release-test.XXXXXXXX")
    trap 'rm -rf "$test_dir"' EXIT
    trap 'exit 130' INT TERM HUP
    version=9.0.0-beta.1
    (OUT="$test_dir/out"; release "$version" "$bridge")
    staged="$test_dir/out/$version"
    commit=$(git rev-parse HEAD)
    "$SELF" check "$staged/programs" "$commit"
    grep -qx "commit $commit" "$staged/built-from" || die "built-from doesn't name the commit."
    (cd "$staged" && sed 1d built-from | shasum -a 256 -c --quiet) || die "built-from doesn't match what's staged."
    if (OUT="$test_dir/out"; release "$version" "$bridge") 2>"$test_dir/refused"; then die "a staged release was replaced."; fi
    grep -q "never replaced" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a staged release wasn't refused as such."; }

    # A program from another commit: its commit's digits changed, as another build's would be.
    cp -Rp "$staged/programs" "$test_dir/other-commit"
    linux="$test_dir/other-commit/rust-program-x86_64-unknown-linux-musl/kuvo-box"
    short=$(printf '%s' "$commit" | cut -c1-12)
    other=$(printf '%s' "$short" | tr 0-9a-f 1-9a-f0)
    LC_ALL=C perl -pi -e "s/$short/$other/g" "$linux"
    if "$SELF" check "$test_dir/other-commit" "$commit" 2>"$test_dir/refused"; then die "a program from another commit was taken."; fi
    grep -q "x86_64-unknown-linux-musl: kuvo-box isn't stamped as built from $short" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a program from another commit wasn't refused as such."; }
    # One for another system: the Apple silicon program where the Intel Mac's goes.
    cp -Rp "$staged/programs" "$test_dir/other-system"
    cp "$staged/programs/rust-program-aarch64-apple-darwin/kuvo-box" "$test_dir/other-system/rust-program-x86_64-apple-darwin/kuvo-box"
    if "$SELF" check "$test_dir/other-system" "$commit" 2>"$test_dir/refused"; then die "a program for another system was taken."; fi
    grep -q "x86_64-apple-darwin: kuvo-box is for another system" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a program for another system wasn't refused as such."; }
    say "Dry run: the six programs built from $short, checked and staged; a staged release isn't replaced; a program from another commit and one for another system are refused."
}

case "${1:-}" in
    fetch-tools) [ $# -eq 1 ] || die "fetch-tools takes no arguments."; fetch_tools ;;
    prebuild) [ $# -eq 1 ] || die "prebuild takes no arguments."; prebuild ;;
    check) [ $# -eq 3 ] || [ $# -eq 4 ] || die "check takes a programs folder, a commit and maybe a version."; check "$2" "$3" "${4:-}" ;;
    check-stamp) [ $# -eq 3 ] || [ $# -eq 4 ] || die "check-stamp takes a programs folder, a commit and maybe a version."; check_stamp "$2" "$3" "${4:-}" ;;
    dry-run) [ $# -eq 2 ] || die "dry-run takes the bridge's folder."; dry_run "$2" ;;
    "" | -*) awk 'NR > 1 && /^set -eu/ { exit } NR > 1' "$0" >&2; exit 2 ;;
    *) [ $# -eq 2 ] || die "give the version and the bridge's folder."; release "$1" "$2" ;;
esac
