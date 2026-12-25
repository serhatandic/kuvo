#!/bin/bash
# Install the actual x64 download in a disposable WSL home, and test install.ps1 in Windows PowerShell
# 5.1, where nothing is installed (test-install.ps1). Run in the PC lane.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
pc=$1 version=$2
host=$KUVO_WIN_HOST
[[ "$host" == *@* ]] || host="kuvo@$host"
[[ "$host" == kuvo@* && "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$ ]] || exit 1
args=(-o BatchMode=yes -i "${KUVO_WIN_KEY:-$HOME/.ssh/id_ed25519_wintest}")
remote=".kuvo-code/install-$(uuidgen)"
run_pc() { ssh -n "${args[@]}" "$host" "$@"; }
cleanup() {
    run_pc "powershell -NoProfile -Command \"Remove-Item -LiteralPath '$remote' -Recurse -Force\""
}
run_pc "powershell -NoProfile -Command \"New-Item -ItemType Directory -Path '$remote' -ErrorAction Stop | Out-Null\""
trap cleanup EXIT
scp "${args[@]}" "$here/check-wsl.sh" "$pc/Kuvo-linux-x86_64.tar.gz" "$pc/install.sh" "$here/test-install.ps1" "$pc/install.ps1" "$host:$remote/"
if [[ -n "${3:-}" ]]; then
    scp "${args[@]}" "$3/keys.json" "$host:$remote/"
fi
run_pc "wsl.exe -d Ubuntu-kuvo-build -u kuvo -- env -i PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin USER=kuvo WSL_DISTRO_NAME=Ubuntu-kuvo-build LANG=C.UTF-8 TERM=dumb unshare -n -U --map-current-user --keep-caps bash $remote/check-wsl.sh $version"
run_pc "powershell -NoProfile -ExecutionPolicy Bypass -File $remote/test-install.ps1 $remote/install.ps1"
