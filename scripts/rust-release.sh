#!/bin/sh
# The Rust box's five programs for a release, built on this Mac from one commit, checked, and staged
# where scripts/private-feed.sh build takes them. Nothing is published.
#
#   scripts/rust-release.sh <version> <bridge>
#       builds kuvo-box for aarch64-apple-darwin, x86_64-apple-darwin, x86_64-unknown-linux-musl,
#       aarch64-unknown-linux-musl and x86_64-pc-windows-gnullvm (with kuvo-starter.exe and
#       libunwind.dll) from this checkout's HEAD, which has no changes, in one build through the box's
#       lane; checks every program is the target's and carries HEAD's commit (build.rs compiles it in);
#       self-tests the ones this Mac runs; and stages them, with the TypeScript bridge (<bridge>: a
#       folder with its signed boxes.json and the pack it names, checked), in
#       $OUT/<version>/{programs,bridge}, beside built-from (the commit and each file's sha256).
#       On any mismatch nothing is staged. A version staged already is never replaced.
#   scripts/rust-release.sh check <programs> <commit>
#       the check alone, on a programs folder (rust-program-<target>/…).
#   scripts/rust-release.sh dry-run <bridge>
#       the proof: a release staged in a temporary folder, its check, and the check refusing a
#       program from another commit and one for another system. All of it goes when it ends.
#
#   OUT          where releases are staged (default ~/.kuvo-code/tmp/rust-release)
#   LLVM_MINGW   llvm-mingw for Windows (default ~/.kuvo-code/tmp/tools/llvm-mingw-20261117-ucrt-macos-universal)
#   ZIG          zig, whose cc builds the Linux programs' C (default ~/.kuvo-code/tmp/tools/ziglang/zig);
#                they link with the toolchain's rust-lld
#   BUN          for scripts/build-built.sh
#
# Self-tests: the Apple silicon program here; the Intel Mac one where Rosetta is installed. The
# Linux and Windows programs aren't run here: say so, and they're run where they run (a lokum
# container, the PC) before the release goes out.
set -eu
SELF=$(cd "$(dirname "$0")" && pwd -P)/$(basename "$0")
cd "$(dirname "$SELF")/.."

TARGETS="aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnullvm"
OUT="${OUT:-$HOME/.kuvo-code/tmp/rust-release}"
LLVM_MINGW="${LLVM_MINGW:-$HOME/.kuvo-code/tmp/tools/llvm-mingw-20261117-ucrt-macos-universal}"
ZIG="${ZIG:-$HOME/.kuvo-code/tmp/tools/ziglang/zig}"

say() { printf '%s\n' "$*"; }
die() { printf 'rust-release: %s\n' "$*" >&2; exit 1; }

# The files a target's program is, as scripts/build-desktop-app.sh takes them.
files_of() { case "$1" in *-windows-*) echo "kuvo-box.exe kuvo-starter.exe libunwind.dll" ;; *) echo kuvo-box ;; esac; }
program_of() { case "$1" in *-windows-*) echo kuvo-box.exe ;; *) echo kuvo-box ;; esac; }

# What `file` says a target's program is.
kind_of() {
    case "$1" in
        aarch64-apple-darwin) echo "Mach-O 64-bit executable arm64" ;;
        x86_64-apple-darwin) echo "Mach-O 64-bit executable x86_64" ;;
        x86_64-unknown-linux-musl) echo "ELF 64-bit LSB*x86-64*static*" ;;
        aarch64-unknown-linux-musl) echo "ELF 64-bit LSB*ARM aarch64*static*" ;;
        x86_64-pc-windows-gnullvm) echo "PE32+ executable*x86-64*" ;;
    esac
}

# Every target's program is there, for its system, and carries the commit (its first 12 digits, as
# build.rs compiles them in: a program from another commit, or built without one, doesn't).
check() {
    programs=$1 commit=$2
    printf '%s' "$commit" | grep -Eq '^[0-9a-f]{40}$' || die "a commit is its 40 hex digits: $commit"
    short=$(printf '%s' "$commit" | cut -c1-12)
    bad=0
    for target in $TARGETS; do
        for name in $(files_of "$target"); do
            [ -s "$programs/rust-program-$target/$name" ] || { say "$target: no $name." >&2; bad=1; }
        done
        program="$programs/rust-program-$target/$(program_of "$target")"
        [ -s "$program" ] || continue
        kind=$(file -b "$program")
        # shellcheck disable=SC2254 # (The kind is a pattern.)
        case "$kind" in $(kind_of "$target")) ;; *) say "$target: its program is for another system ($kind)." >&2; bad=1; continue ;; esac
        if ! LC_ALL=C grep -aqF "$short" "$program"; then
            say "$target: its program wasn't built from $short." >&2
            bad=1
        fi
    done
    [ "$bad" = 0 ] || return 1
    say "All five programs are for their systems and were built from $short."
}

# The TypeScript bridge: a signed release that isn't a Rust one, and the pack it names, beside it.
check_bridge() {
    python3 -I - "$1" <<'EOF'
import base64, hashlib, json, sys, urllib.parse
from pathlib import Path
folder = Path(sys.argv[1])
try:
    manifest = json.loads(base64.b64decode(json.loads((folder / "boxes.json").read_text())["manifest"]))
except (OSError, ValueError, KeyError) as error:
    sys.exit(f"rust-release: the bridge's boxes.json can't be read: {error}")
if manifest.get("launch") == "rust":
    sys.exit("rust-release: the bridge is a TypeScript release, not a Rust one.")
name = urllib.parse.urlparse(manifest["pack"]["url"]).path.rsplit("/", 1)[-1]
try:
    data = (folder / name).read_bytes()
except OSError:
    sys.exit(f"rust-release: the bridge's pack {name} isn't beside its boxes.json.")
if hashlib.sha256(data).hexdigest() != manifest["pack"]["sha256"]:
    sys.exit(f"rust-release: the bridge's pack {name} isn't the one its boxes.json names.")
print(manifest["version"], name)
EOF
}

# The C compilers and linkers each target is built with, through wrappers in $1.
toolchain() {
    tools=$1
    [ -x "$ZIG" ] || die "no zig at $ZIG (ZIG): the Linux programs' C is built with it."
    [ -x "$LLVM_MINGW/bin/x86_64-w64-mingw32-clang" ] || die "no llvm-mingw at $LLVM_MINGW (LLVM_MINGW)."
    sysroot=$(cd box && rustc --print sysroot)
    lld="$sysroot/lib/rustlib/aarch64-apple-darwin/bin/rust-lld"
    [ -x "$lld" ] || die "the toolchain has no rust-lld ($lld)."
    # (rust-lld finds the toolchain's LLVM only with its lib folder named: set here, since macOS
    # drops DYLD_ variables on the way through /bin/sh. Named rust-lld, rustc gives it its flavor.)
    mkdir "$tools/lld"
    printf '#!/bin/sh\nexport DYLD_LIBRARY_PATH=%s\nexec %s "$@"\n' "'$sysroot/lib'" "'$lld'" >"$tools/lld/rust-lld"
    for arch in x86_64 aarch64; do
        printf '#!/bin/sh\nexport ZIG_GLOBAL_CACHE_DIR=%s\nfor arg; do shift; case "$arg" in --target=*) ;; *) set -- "$@" "$arg" ;; esac; done\nexec %s cc -target %s-linux-musl "$@"\n' \
            "'$tools/zig-cache'" "'$ZIG'" "$arch" >"$tools/$arch-musl-cc"
    done
    printf '#!/bin/sh\nexport ZIG_GLOBAL_CACHE_DIR=%s\nexec %s ar "$@"\n' "'$tools/zig-cache'" "'$ZIG'" >"$tools/musl-ar"
    chmod 755 "$tools/lld/rust-lld" "$tools"/*-musl-cc "$tools/musl-ar"
    for arch in x86_64 aarch64; do
        upper=$(printf '%s' "$arch" | tr a-z A-Z)
        export "CC_${arch}_unknown_linux_musl=$tools/$arch-musl-cc" "AR_${arch}_unknown_linux_musl=$tools/musl-ar"
        export "CFLAGS_${arch}_unknown_linux_musl=-fno-sanitize=all"
        export "CARGO_TARGET_${upper}_UNKNOWN_LINUX_MUSL_LINKER=$tools/lld/rust-lld"
        export "CARGO_TARGET_${upper}_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-C linker-flavor=ld.lld"
    done
    export CC_x86_64_pc_windows_gnullvm="$LLVM_MINGW/bin/x86_64-w64-mingw32-clang"
    export AR_x86_64_pc_windows_gnullvm="$LLVM_MINGW/bin/llvm-ar"
    export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER="$LLVM_MINGW/bin/x86_64-w64-mingw32-clang"
    # (Each target's flags are its own, as above: none from the caller's environment.)
    unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
    # (The Macs' as the release's: from macOS 13.)
    export MACOSX_DEPLOYMENT_TARGET=13.0
}

release() {
    version=$1 bridge=$2
    printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$' || die "not a release's version: $version"
    [ -d "$bridge" ] || die "no bridge folder at $bridge."
    bridge=$(cd "$bridge" && pwd -P)
    [ -z "$(git status --porcelain --untracked-files=no)" ] || die "this checkout has changes not committed: a release is built from one commit."
    commit=$(git rev-parse HEAD)
    dest="$OUT/$version"
    [ ! -e "$dest" ] || die "$dest is there already: a staged release is never replaced."
    bridge_says=$(check_bridge "$bridge")
    say "Building the Rust release $version from $commit, with the ${bridge_says% *} bridge."
    [ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || die "the five programs are built on a Mac with Apple silicon."

    temporary=${TMPDIR:-/tmp}
    work=$(mktemp -d "${temporary%/}/kuvo-rust-release.XXXXXXXX")
    work=$(cd "$work" && pwd -P)
    trap 'rm -rf "$work" "$dest.partial"' EXIT
    trap 'exit 130' INT TERM HUP
    mkdir "$work/tools"
    PATH="$(printf '%s\n' "$HOME"/.kuvo-code/tools/*/bin | tr '\n' ':')$PATH"
    export PATH
    toolchain "$work/tools"
    ./scripts/build-built.sh >/dev/null
    [ -z "$(git status --porcelain --untracked-files=no)" ] || die "building the generated files changed the checkout: commit them first."

    # One build, every target, in the box's lane; the commit compiled in as the release
    # pipeline's (build.rs reads GITHUB_SHA). No incremental caches for a release.
    set --
    for target in $TARGETS; do set -- "$@" --target "$target"; done
    target_dir=$(cd box && cargo metadata --format-version 1 --no-deps --locked | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
    GITHUB_SHA="$commit" CARGO_INCREMENTAL=0 ./scripts/cargo-box.sh build --locked --release -p kuvo-box --bin kuvo-box --bin kuvo-starter "$@"
    [ "$(git rev-parse HEAD)" = "$commit" ] && [ -z "$(git status --porcelain --untracked-files=no)" ] ||
        die "the checkout changed while it built: nothing staged."

    programs="$work/programs"
    for target in $TARGETS; do
        mkdir -p "$programs/rust-program-$target"
        built="$target_dir/$target/release"
        case "$target" in
            *-windows-*)
                cp "$built/kuvo-box.exe" "$built/kuvo-starter.exe" "$programs/rust-program-$target/"
                cp "$LLVM_MINGW/x86_64-w64-mingw32/bin/libunwind.dll" "$programs/rust-program-$target/"
                ;;
            *) cp "$built/kuvo-box" "$programs/rust-program-$target/" ;;
        esac
    done
    check "$programs" "$commit" || die "nothing staged: a program isn't what the release needs."

    engine=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["version"])' box/src/shared/engine-pin.json)
    selftest() { [ "$("$@" selftest --engine "$engine")" = ok ] || die "$1 failed its self-test: nothing staged."; }
    selftest "$programs/rust-program-aarch64-apple-darwin/kuvo-box"
    say "aarch64-apple-darwin: self-test ok."
    if arch -x86_64 /usr/bin/true 2>/dev/null; then
        selftest arch -x86_64 "$programs/rust-program-x86_64-apple-darwin/kuvo-box"
        say "x86_64-apple-darwin: self-test ok, under Rosetta."
    else
        say "x86_64-apple-darwin: not run here (no Rosetta)."
    fi
    say "Linux and Windows: not run here. Before the release goes out: the Linux programs in a lokum container, the Windows one on the PC."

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
    check "$dest.partial/programs" "$commit" >/dev/null || die "the staged copy doesn't check: nothing staged."
    mv "$dest.partial" "$dest"
    say "Staged in $dest: scripts/private-feed.sh build $version takes it."
}

dry_run() {
    bridge=$1
    temporary=${TMPDIR:-/tmp}
    test_dir=$(mktemp -d "${temporary%/}/kuvo-rust-release-test.XXXXXXXX")
    trap 'rm -rf "$test_dir"' EXIT
    trap 'exit 130' INT TERM HUP
    version=9.0.0-beta.1
    OUT="$test_dir/out" "$SELF" "$version" "$bridge"
    staged="$test_dir/out/$version"
    commit=$(git rev-parse HEAD)
    "$SELF" check "$staged/programs" "$commit"
    grep -qx "commit $commit" "$staged/built-from" || die "built-from doesn't name the commit."
    (cd "$staged" && sed 1d built-from | shasum -a 256 -c --quiet) || die "built-from doesn't match what's staged."
    if OUT="$test_dir/out" "$SELF" "$version" "$bridge" 2>"$test_dir/refused"; then die "a staged release was replaced."; fi
    grep -q "never replaced" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a staged release wasn't refused as such."; }

    # A program from another commit: its commit's digits changed, as another build's would be.
    cp -Rp "$staged/programs" "$test_dir/other-commit"
    linux="$test_dir/other-commit/rust-program-x86_64-unknown-linux-musl/kuvo-box"
    short=$(printf '%s' "$commit" | cut -c1-12)
    other=$(printf '%s' "$short" | tr 0-9a-f 1-9a-f0)
    LC_ALL=C perl -pi -e "s/$short/$other/g" "$linux"
    if "$SELF" check "$test_dir/other-commit" "$commit" 2>"$test_dir/refused"; then die "a program from another commit was taken."; fi
    grep -q "x86_64-unknown-linux-musl: its program wasn't built from $short" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a program from another commit wasn't refused as such."; }
    # One for another system: the Apple silicon program where the Intel Mac's goes.
    cp -Rp "$staged/programs" "$test_dir/other-system"
    cp "$staged/programs/rust-program-aarch64-apple-darwin/kuvo-box" "$test_dir/other-system/rust-program-x86_64-apple-darwin/kuvo-box"
    if "$SELF" check "$test_dir/other-system" "$commit" 2>"$test_dir/refused"; then die "a program for another system was taken."; fi
    grep -q "x86_64-apple-darwin: its program is for another system" "$test_dir/refused" || { cat "$test_dir/refused" >&2; die "a program for another system wasn't refused as such."; }
    say "Dry run: the five programs built from $short, checked and staged; a staged release isn't replaced; a program from another commit and one for another system are refused."
}

case "${1:-}" in
    check) [ $# -eq 3 ] || die "check takes a programs folder and a commit."; check "$2" "$3" ;;
    dry-run) [ $# -eq 2 ] || die "dry-run takes the bridge's folder."; dry_run "$2" ;;
    "" | -*) awk 'NR > 1 && /^set -eu/ { exit } NR > 1' "$0" >&2; exit 2 ;;
    *) [ $# -eq 2 ] || die "give the version and the bridge's folder."; release "$1" "$2" ;;
esac
