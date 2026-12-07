#!/bin/bash
# Makes a Linux release as it would be published (both archives and their install.sh), signed with a
# test key, for scripts/desktop-pc/test-install.sh and for trying the script by hand. Run on a Mac.
#
#   test-linux-release.sh --out <folder> --version <version> --key <test key.pem> --programs <folder>
#                         [--app-x64 <kuvo>] [--app-arm64 <kuvo>] [--from <address>]
#
# <programs> holds rust-program-<target>/ for every target, as scripts/rust-release.sh stages them.
# Without an app, a stand-in is packed that notes in ~/opened how it was opened. Every computer takes
# only a release signed with Kuvo's own key: one made here is for a home folder of a test's own
# (KUVO_TEST_RELEASE_KEY), or for a box built to trust the test key.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
usage() { awk 'NR > 1 && /^set -/ { exit } NR > 1' "$0" >&2; exit 2; }
out= version= key= programs= app_x86_64= app_aarch64= from=
while (($#)); do
    (($# >= 2)) || usage
    case "$1" in
        --out) out=$2 ;; --version) version=$2 ;; --key) key=$2 ;; --programs) programs=$2 ;;
        --app-x64) app_x86_64=$2 ;; --app-arm64) app_aarch64=$2 ;; --from) from=$2 ;;
        *) usage ;;
    esac
    shift 2
done
[[ -n "$out" && -n "$version" && -f "$key" && -d "$programs" ]] || usage
mkdir -p "$out" "$root/.claude"
out=$(cd "$out" && pwd -P) programs=$(cd "$programs" && pwd -P) key=$(cd "$(dirname "$key")" && pwd -P)/$(basename "$key")
work=$(mktemp -d "$root/.claude/linux-release.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
cd "$root"
# Every target's pack, as a release has them: the signed manifest names them all.
for folder in "$programs"/rust-program-*; do
    target=${folder##*/rust-program-}
    case "$target" in *windows*) program=kuvo-box.exe ;; *) program=kuvo-box ;; esac
    scripts/box-release.sh --rust-pack "$target" "$folder/$program" "$version" "$work/$target" >/dev/null
    cp "$work/$target/box-$version-$target.tar.gz" "$work/"
done
cp "$work/box-$version-aarch64-apple-darwin.tar.gz" "$work/box-$version.tar.gz"
KUVO_BOX_SIGNING_KEY=$(cat "$key") node scripts/sign-box.mjs "$version" "$work/box-$version.tar.gz" \
    "https://github.com/serhatandic/kuvo/releases/download/v$version/box-$version.tar.gz" --rust-packs > "$work/boxes.json"
commit=$(git rev-parse HEAD)
for processor in x86_64 aarch64; do
    target=$processor-unknown-linux-musl
    media="$work/$processor/kuvo/box-release"
    mkdir -p "$media"
    cp "$work/boxes.json" "$work/box-$version-$target.tar.gz" "$work/$target/kuvo-install" "$work/$target/kuvo-install-bin" "$media/"
    app="app_$processor"
    if [[ -n "${!app}" ]]; then
        cp "${!app}" "$work/$processor/kuvo/kuvo"
    else
        printf '#!/bin/sh\nprintf "%%s\\n" "%s $*" >> "$HOME/opened"\n[ "${1:-}" != --stay ] || exec sleep 300\n' "$version" > "$work/$processor/kuvo/kuvo"
    fi
    scripts/desktop-pc/linux-archive.sh "$root" "$work/$processor/kuvo" "$commit" "$out/Kuvo-linux-$processor.tar.gz"
done
scripts/linux-installer.py "$out" --stand-in ${from:+--from "$from"}
ls -l "$out"
