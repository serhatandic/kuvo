#!/bin/bash
# Build one committed desktop revision on a Windows build host, under its separate kuvo account.
set -euo pipefail
export COPYFILE_DISABLE=1
here=$(cd "$(dirname "$0")" && pwd -P)
root=$(git -C "$here" rev-parse --show-toplevel)
usage() { echo 'Usage: KUVO_WIN_HOST=kuvo@host KUVO_WIN_KEY=key build-desktop-pc.sh [--clean] [--commit ref] [--out directory] --box-release directory target' >&2; exit 2; }
clean=0 ref=HEAD out="$root/.claude/desktop-builds" release= target=
while (($#)); do
    case "$1" in
        --clean) clean=1; shift ;;
        --commit) (($# >= 2)) || usage; ref=$2; shift 2 ;;
        --out) (($# >= 2)) || usage; out=$2; shift 2 ;;
        --box-release) (($# >= 2)) || usage; release=$2; shift 2 ;;
        windows-x64|windows-arm64|linux-x64|linux-arm64) [[ -z "$target" ]] || usage; target=$1; shift ;;
        *) usage ;;
    esac
done
[[ -n "$target" && -n "$release" ]] || usage
[[ "$target" != linux-arm64 ]] || { echo 'Linux ARM64 cross-build is not set up yet.' >&2; exit 1; }
[[ -n "${KUVO_WIN_HOST:-}" ]] || usage
host=$KUVO_WIN_HOST
[[ "$host" == *@* ]] || host="kuvo@$host"
[[ "$host" == kuvo@* ]] || { echo 'Use the dedicated kuvo build account.' >&2; exit 2; }
key=${KUVO_WIN_KEY:-$HOME/.ssh/id_ed25519_wintest}
commit=$(git -C "$root" rev-parse --verify "$ref^{commit}")
release=$(cd "$release" && pwd -P)
[[ -s "$release/boxes.json" ]] || { echo 'Missing box-release/boxes.json' >&2; exit 2; }
version=$(python3 -c 'import base64,json,sys; print(json.loads(base64.b64decode(json.load(open(sys.argv[1]))["manifest"]))["version"])' "$release/boxes.json")
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$ ]] || { echo 'Invalid release version.' >&2; exit 2; }
case "$target" in windows-*) test -s "$release/kuvo-box.exe"; ext=zip; exe=kuvo.exe ;; linux-*) test -x "$release/kuvo-install"; ext=tar.gz; exe=kuvo ;; esac
mkdir -p "$out"
out=$(cd "$out" && pwd -P)
name="kuvo-$commit-$target"
log="$out/$name-$(date -u +%Y%m%dT%H%M%SZ).log"
mkdir -p "$root/.claude"
work=$(mktemp -d "$root/.claude/desktop-pc.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/source" "$work/kuvo"
# Only tracked source, not the caller's modified files or its home. Build generated route data
# from that exact snapshot before shipping it; native Cargo does not need Bun.
git -C "$root" archive "$commit" gpui box protocol catalog scripts LICENSE mac/AppIcon.icon | tar -xf - -C "$work/source"
(cd "$work/source" && scripts/build-built.sh) 2>&1 | tee "$log"
# Ship only the build inputs, not node_modules, and no credentials or local build output.
tar -czf "$work/source.tar.gz" -C "$work/source" gpui box/Cargo.toml box/Cargo.lock box/rust-toolchain.toml box/crates protocol/vectors/routes/shapes/answers.json protocol/vectors/routes/features.json protocol/gate-required.txt LICENSE catalog
# Hold the shared PC lane for transfer, build and download. The runner scripts live in the
# local checkout; the application sources and generated files are exclusively from the commit.
export KUVO_PC_HOST="$host" KUVO_PC_KEY="$key"
set +e
"${KUVO_HEAVY_SH:-$here/heavy.sh}" pc bash "$here/desktop-pc/transfer.sh" "$work" "$target" "$commit" "$clean" "$exe" "$version" 2>&1 | tee -a "$log"
status=${PIPESTATUS[0]}
set -e
((status == 0)) || exit "$status"
cp -R "$release" "$work/kuvo/box-release"
if [[ "$target" == linux-* ]]; then
    cp "$work/source/gpui/scripts/linux/install.sh" "$work/kuvo/install.sh"
    sips -Z 512 "$work/source/mac/AppIcon.icon/Assets/artwork-light.png" --out "$work/kuvo/kuvo.png" >/dev/null
    chmod 755 "$work/kuvo/kuvo" "$work/kuvo/install.sh"
    tar -czf "$work/$name.$ext" -C "$work" kuvo
else
    (cd "$work" && zip -qr "$name.$ext" kuvo)
fi
mv "$work/$name.$ext" "$out/$name.$ext"
wc -c "$work/kuvo/$exe" "$out/$name.$ext" | tee -a "$log"
du -sk "$work/kuvo" | tee -a "$log"
printf 'Artifact: %s\n' "$out/$name.$ext" | tee -a "$log"
