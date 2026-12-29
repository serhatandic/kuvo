#!/bin/bash
# Build one committed desktop revision on a Windows build host, under its separate kuvo account.
# For Windows with its box release, that's the app's folder (a zip) and KuvoSetup-x64.exe or
# KuvoSetup-arm64.exe, the setup people download. For Linux, it's Kuvo-linux-x86_64.tar.gz or
# Kuvo-linux-aarch64.tar.gz; and once both are in the output folder, built from one commit and
# carrying one release, the install.sh that downloads them (scripts/linux-installer.py). For each, also
# the pack installed apps are updated from, app-<version>-<target>.tar.gz (scripts/app-pack.mjs).
# With --generated, the route data made from the commit is kept in that folder, by its commit and with its
# checksums, and the next target of the same commit takes it.
set -euo pipefail
umask 022
export COPYFILE_DISABLE=1
here=$(cd "$(dirname "$0")" && pwd -P)
root=$(git -C "$here" rev-parse --show-toplevel)
usage() { echo 'Usage: KUVO_WIN_HOST=kuvo@host KUVO_WIN_KEY=key build-desktop-pc.sh [--clean] [--commit ref] [--out directory] [--generated directory] (--box-release directory | --binary-only --version version) target' >&2; exit 2; }
clean=0 ref=HEAD out="$root/.claude/desktop-builds" release= target= version= binary_only=0 generated=
while (($#)); do
    case "$1" in
        --clean) clean=1; shift ;;
        --commit) (($# >= 2)) || usage; ref=$2; shift 2 ;;
        --out) (($# >= 2)) || usage; out=$2; shift 2 ;;
        --box-release) (($# >= 2)) || usage; release=$2; shift 2 ;;
        --generated) (($# >= 2)) || usage; generated=$2; shift 2 ;;
        --binary-only) binary_only=1; shift ;;
        --version) (($# >= 2)) || usage; version=$2; shift 2 ;;
        windows-x64|windows-arm64|linux-x64|linux-arm64) [[ -z "$target" ]] || usage; target=$1; shift ;;
        *) usage ;;
    esac
done
[[ -n "$target" ]] || usage
if ((binary_only)); then
    [[ -z "$release" && -n "$version" ]] || usage
else
    [[ -n "$release" && -z "$version" ]] || usage
fi
[[ -n "${KUVO_WIN_HOST:-}" ]] || usage
host=$KUVO_WIN_HOST
[[ "$host" == *@* ]] || host="kuvo@$host"
[[ "$host" == kuvo@* ]] || { echo 'Use the dedicated kuvo build account.' >&2; exit 2; }
key=${KUVO_WIN_KEY:-$HOME/.ssh/id_ed25519_wintest}
commit=$(git -C "$root" rev-parse --verify "$ref^{commit}")
case "$target" in
    windows-x64) pack_target=x86_64-pc-windows-gnullvm; exe=kuvo.exe; ext=zip ;;
    windows-arm64) pack_target=aarch64-pc-windows-gnullvm; exe=kuvo.exe; ext=zip ;;
    linux-x64) pack_target=x86_64-unknown-linux-musl; exe=kuvo; ext=tar.gz ;;
    linux-arm64) pack_target=aarch64-unknown-linux-musl; exe=kuvo; ext=tar.gz ;;
esac
if (( !binary_only )); then
    release=$(cd "$release" && pwd -P)
    [[ -s "$release/boxes.json" ]] || { echo 'Missing box-release/boxes.json' >&2; exit 2; }
    version=$(python3 - "$release" "$pack_target" <<'PYTHON'
import base64, json, os, pathlib, sys, urllib.parse
media = pathlib.Path(sys.argv[1])
manifest = json.loads(base64.b64decode(json.loads((media / "boxes.json").read_text())["manifest"]))
pack = manifest.get("packs", {}).get(sys.argv[2])
if not pack:
    sys.exit("Carried release has no pack for " + sys.argv[2])
filename = pathlib.Path(urllib.parse.urlparse(pack["url"]).path).name
if not (media / filename).is_file():
    sys.exit("Carried release is missing " + filename)
if sys.argv[2] == "aarch64-unknown-linux-musl":
    bootstrap = media / "kuvo-install-bin"
    if manifest.get("launch") == "rust" or bootstrap.exists():
        if not bootstrap.is_file() or not os.access(bootstrap, os.X_OK):
            sys.exit("ARM64 release needs executable kuvo-install-bin")
        with bootstrap.open("rb") as stream:
            header = stream.read(20)
        if header[:6] != b"\x7fELF\x02\x01" or header[18:20] != b"\xb7\x00":
            sys.exit("ARM64 release needs an AArch64 ELF kuvo-install-bin")
# The box the Windows app carries is for its own CPU (an x64 one would only run emulated on ARM64).
machines = {"x86_64-pc-windows-gnullvm": 0x8664, "aarch64-pc-windows-gnullvm": 0xAA64}
if sys.argv[2] in machines:
    box = media / "kuvo-box.exe"
    header = box.read_bytes()[:4096] if box.is_file() else b""
    start = int.from_bytes(header[0x3C:0x40], "little") if len(header) >= 0x40 else 0
    if header[:2] != b"MZ" or header[start:start + 4] != b"PE\0\0" or \
            int.from_bytes(header[start + 4:start + 6], "little") != machines[sys.argv[2]]:
        sys.exit("Carried release needs the kuvo-box.exe for " + sys.argv[2])
print(manifest["version"])
PYTHON
)
    case "$target" in windows-*) test -s "$release/kuvo-box.exe" ;; linux-*) test -x "$release/kuvo-install" ;; esac
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$ ]] || { echo 'Invalid release version.' >&2; exit 2; }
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
made=(protocol/vectors/routes/shapes/answers.json protocol/vectors/routes/features.json)
kept="$generated/$commit"
if [[ -n "$generated" && -d "$kept" ]]; then
    (cd "$kept" && shasum -a 256 -c --quiet SHA256SUMS && tar -cf - "${made[@]}") | tar -xf - -C "$work/source" ||
        { echo "The route data kept in $kept isn't as it was made: delete that folder and build again." >&2; exit 1; }
    echo "The route data of $commit, made for an earlier target." | tee "$log"
else
    (cd "$work/source" && scripts/build-built.sh) 2>&1 | tee "$log"
    if [[ -n "$generated" ]]; then
        mkdir "$work/generated"
        (cd "$work/source" && tar -cf - "${made[@]}") | tar -xf - -C "$work/generated"
        (cd "$work/generated" && shasum -a 256 "${made[@]}" > SHA256SUMS)
        mkdir -p "$generated"
        mv "$work/generated" "$kept"
    fi
fi
# Ship only the build inputs, not node_modules, and no credentials or local build output.
tar -czf "$work/source.tar.gz" -C "$work/source" gpui box/Cargo.toml box/Cargo.lock box/rust-toolchain.toml box/crates "${made[@]}" protocol/gate-required.txt LICENSE catalog
((binary_only)) || cp -R "$release" "$work/kuvo/box-release"
# Hold the shared PC lane for transfer, build and download. The runner scripts live in the
# local checkout; the application sources and generated files are exclusively from the commit.
export KUVO_PC_HOST="$host" KUVO_PC_KEY="$key"
set +e
"${KUVO_HEAVY_SH:-$here/heavy.sh}" pc bash "$here/desktop-pc/transfer.sh" "$work" "$target" "$commit" "$clean" "$exe" "$version" 2>&1 | tee -a "$log"
status=${PIPESTATUS[0]}
set -e
((status == 0)) || exit "$status"
if ((binary_only)); then
    case "$target" in windows-*) suffix=.exe ;; *) suffix= ;; esac
    mv "$work/kuvo/$exe" "$out/$name$suffix"
    wc -c "$out/$name$suffix" | tee -a "$log"
    printf 'Artifact (app only): %s\n' "$out/$name$suffix" | tee -a "$log"
    exit 0
fi
if [[ "$target" == linux-* ]]; then
    "$here/desktop-pc/linux-archive.sh" "$work/source" "$work/kuvo" "$commit" "$work/$name.$ext"
else
    python3 -I "$work/source/scripts/desktop-pc/check-setup.py" "$work/KuvoSetup.exe" "$work/kuvo/launcher.exe"
    (cd "$work" && zip -qr "$name.$ext" kuvo)
fi
mv "$work/$name.$ext" "$out/$name.$ext"
# What an installed app becomes this version from: named in the signed manifest by `sign-box.mjs --apps`.
pack=$(node "$here/app-pack.mjs" "$pack_target" "$version" "$work/kuvo" "$out" "$commit")
wc -c "$pack" | tee -a "$log"
# What a person downloads on Linux, as it's published: the same archive, and the script for it.
if [[ "$target" == linux-* ]]; then
    case "$target" in linux-x64) processor=x86_64 other=aarch64 ;; *) processor=aarch64 other=x86_64 ;; esac
    ln -f "$out/$name.$ext" "$out/Kuvo-linux-$processor.tar.gz"
    rm -f -- "$out/install.sh"
    if [[ ! -f "$out/Kuvo-linux-$other.tar.gz" ]]; then
        printf 'No install.sh yet: it needs Kuvo-linux-%s.tar.gz too.\n' "$other" | tee -a "$log"
    else
        # (The commit's own, like the archives.)
        set +e
        "$work/source/scripts/linux-installer.py" "$out" 2>&1 | tee -a "$log"
        status=${PIPESTATUS[0]}
        set -e
        case "$status" in
            0) ;;
            3) printf 'No install.sh yet: build the other processor again.\n' | tee -a "$log" ;;
            *) exit "$status" ;;
        esac
    fi
fi
# What a person downloads on Windows, as it's published.
if [[ "$target" == windows-* ]]; then
    setup="$out/KuvoSetup-${target#windows-}.exe"
    # scp can bring back a private file even with a public umask.
    chmod 755 "$work/KuvoSetup.exe"
    mv "$work/KuvoSetup.exe" "$setup"
    wc -c "$setup" | tee -a "$log"
fi
wc -c "$work/kuvo/$exe" "$out/$name.$ext" | tee -a "$log"
du -sk "$work/kuvo" | tee -a "$log"
printf 'Artifact: %s\n' "$out/$name.$ext" ${setup:+"$setup"} | tee -a "$log"
