#!/bin/bash
# Exercise the real CLI and packaging with stand-in release media and a stand-in SSH endpoint.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
mkdir -p "$root/.claude"
work=$(mktemp -d "$root/.claude/arm64-package.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/media"
python3 - "$work/media" <<'PY'
import base64, json, pathlib, sys
media = pathlib.Path(sys.argv[1])
manifest = {"version": "0.8.0", "packs": {
    "x86_64-unknown-linux-musl": {"url": "https://example.invalid/x64.tar.gz"}
}}
(media / "boxes.json").write_text(json.dumps({"manifest": base64.b64encode(json.dumps(manifest).encode()).decode()}))
(media / "x64.tar.gz").touch()
PY
touch "$work/media/kuvo-install"
chmod +x "$work/media/kuvo-install"
export KUVO_WIN_HOST=kuvo@example.invalid
if "$root/scripts/build-desktop-pc.sh" --out "$work/out" --box-release "$work/media" linux-arm64 > "$work/log" 2>&1; then
    echo 'Accepted release without an ARM64 box pack' >&2
    exit 1
fi
grep -Fx 'Carried release has no pack for aarch64-unknown-linux-musl' "$work/log"
# The pack must be present locally, not just advertised in the manifest.
python3 - "$work/media/boxes.json" <<'PY'
import base64, json, pathlib, sys
path = pathlib.Path(sys.argv[1])
signed = json.loads(path.read_text())
manifest = json.loads(base64.b64decode(signed["manifest"]))
manifest["packs"]["aarch64-unknown-linux-musl"] = {"url": "https://example.invalid/arm64.tar.gz"}
signed["manifest"] = base64.b64encode(json.dumps(manifest).encode()).decode()
path.write_text(json.dumps(signed))
PY
if "$root/scripts/build-desktop-pc.sh" --out "$work/out" --box-release "$work/media" linux-arm64 > "$work/log" 2>&1; then
    echo 'Accepted missing ARM64 pack file' >&2
    exit 1
fi
grep -Fx 'Carried release is missing arm64.tar.gz' "$work/log"
# Rust media needs a matching native bootstrap, not an x64 one.
touch "$work/media/arm64.tar.gz"
python3 - "$work/media/boxes.json" <<'PYTHON'
import base64, json, pathlib, sys
path = pathlib.Path(sys.argv[1])
signed = json.loads(path.read_text())
manifest = json.loads(base64.b64decode(signed["manifest"]))
manifest["launch"] = "rust"
signed["manifest"] = base64.b64encode(json.dumps(manifest).encode()).decode()
path.write_text(json.dumps(signed))
PYTHON
if "$root/scripts/build-desktop-pc.sh" --out "$work/out" --box-release "$work/media" linux-arm64 > "$work/log" 2>&1; then
    echo 'Accepted missing ARM64 bootstrap' >&2
    exit 1
fi
grep -Fx 'ARM64 release needs executable kuvo-install-bin' "$work/log"
python3 - "$work/media/kuvo-install-bin" <<'PYTHON'
import pathlib, sys
# x86-64 ELF header, enough to exercise architecture validation.
pathlib.Path(sys.argv[1]).write_bytes(bytes.fromhex("7f454c4602010100000000000000000002003e00"))
PYTHON
chmod +x "$work/media/kuvo-install-bin"
if "$root/scripts/build-desktop-pc.sh" --out "$work/out" --box-release "$work/media" linux-arm64 > "$work/log" 2>&1; then
    echo 'Accepted x64 bootstrap for ARM64' >&2
    exit 1
fi
grep -Fx 'ARM64 release needs an AArch64 ELF kuvo-install-bin' "$work/log"
# Windows ARM64 media carries the box for its own CPU, not the x64 one.
mkdir "$work/windows"
python3 - "$work/windows" <<'PYTHON'
import base64, json, pathlib, sys
media = pathlib.Path(sys.argv[1])
manifest = {"version": "0.8.0", "launch": "rust", "packs": {
    "aarch64-pc-windows-gnullvm": {"url": "https://example.invalid/windows-arm64.tar.gz"}}}
(media / "boxes.json").write_text(json.dumps({"manifest": base64.b64encode(json.dumps(manifest).encode()).decode()}))
(media / "windows-arm64.tar.gz").touch()
PYTHON
pe() { python3 -c 'import sys; h = bytearray(0x100); h[:2] = b"MZ"; h[0x3C] = 0x80; h[0x80:0x84] = b"PE\0\0"; h[0x84:0x86] = int(sys.argv[2], 16).to_bytes(2, "little"); open(sys.argv[1], "wb").write(h)' "$work/windows/kuvo-box.exe" "$1"; }
pe 8664
if "$root/scripts/build-desktop-pc.sh" --out "$work/out" --box-release "$work/windows" windows-arm64 > "$work/log" 2>&1; then
    echo 'Accepted an x64 box for Windows ARM64' >&2
    exit 1
fi
grep -Fx 'Carried release needs the kuvo-box.exe for aarch64-pc-windows-gnullvm' "$work/log"
# The ARM64 one passes the release's checks (stopped right after them by an output folder that
# can't be made, before anything is built).
pe AA64
if "$root/scripts/build-desktop-pc.sh" --out "$work/windows/kuvo-box.exe/out" --box-release "$work/windows" windows-arm64 > "$work/log" 2>&1; then
    echo 'Went on past an output folder that cannot be made' >&2
    exit 1
fi
if grep -q 'Carried release' "$work/log"; then cat "$work/log" >&2; exit 1; fi
grep -q 'Not a directory' "$work/log"
# Exercise archive assembly and binary-only mode through the actual transfer script.
# Only the unreachable SSH endpoint is replaced; the remote compilation is not tested.
python3 - "$work/media/kuvo-install-bin" <<'PYTHON'
import pathlib, sys
pathlib.Path(sys.argv[1]).write_bytes(bytes.fromhex("7f454c460201010000000000000000000200b700"))
PYTHON
mkdir "$work/bin"
export FAKE_PC="$work"
cat > "$work/bin/ssh" <<'SH'
#!/bin/bash
set -eu
case "${*: -1}" in
    *'New-Item -ItemType Directory'*) ;;
    *'build.ps1 linux-arm64 '*) printf '%s\n' "${*: -1}" >> "$FAKE_PC/dispatch" ;;
    *) exit 1 ;;
esac
SH
cat > "$work/bin/scp" <<'SH'
#!/bin/bash
set -eu
case "${*: -1}" in
    kuvo@example.invalid:.kuvo-code/desktop-build/)
        # Both scripts needed for the WSL cross-build must be transferred.
        [[ " $* " == *'/build-linux.sh '* && " $* " == *'/setup-linux-arm64.sh '* ]]
        ;;
    *)
        [[ "${@: -2:1}" == kuvo@example.invalid:.kuvo-code/desktop-build/linux-arm64-*/kuvo ]]
        printf 'stand-in remote ARM64 app\n' > "${*: -1}"
        ;;
esac
SH
chmod +x "$work/bin/ssh" "$work/bin/scp"
export PATH="$work/bin:$PATH"
commit=$(git -C "$root" rev-parse HEAD)
"$root/scripts/build-desktop-pc.sh" --commit "$commit" --out "$work/out" --box-release "$work/media" linux-arm64
archive="$work/out/kuvo-$commit-linux-arm64.tar.gz"
tar -tzf "$archive" | grep -Fx 'kuvo/box-release/arm64.tar.gz'
tar -tzf "$archive" | grep -Fx 'kuvo/box-release/kuvo-install-bin'
mkdir "$work/extracted"
tar -xzf "$archive" -C "$work/extracted"
test -x "$work/extracted/kuvo/kuvo"
test -x "$work/extracted/kuvo/install.sh"
test -f "$work/extracted/kuvo/kuvo.png"
grep -Fx 'stand-in remote ARM64 app' "$work/extracted/kuvo/kuvo"
"$root/scripts/build-desktop-pc.sh" --commit "$commit" --out "$work/out" --binary-only --version 0.8.0 linux-arm64
grep -Fx 'stand-in remote ARM64 app' "$work/out/kuvo-$commit-linux-arm64"
test "$(wc -l < "$work/dispatch" | tr -d ' ')" = 2
