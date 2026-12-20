#!/bin/bash
# Under the PC lane. Pass --check during preflight, or a folder of disposable
# program copies before calculating the hashes in the Windows packs.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
host=$KUVO_WIN_HOST
[[ "$host" == *@* ]] || host="kuvo@$host"
[[ "$host" == kuvo@* && $KUVO_WIN_CERT_SHA1 =~ ^[a-fA-F0-9]{40}$ ]] || exit 1
args=(-o BatchMode=yes -i "${KUVO_WIN_KEY:-$HOME/.ssh/id_ed25519_wintest}")
pc() { ssh -n "${args[@]}" "$host" "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass $*"; }
remote=".kuvo-code/sign-$(uuidgen)"
pc "-Command \"New-Item -ItemType Directory -Path '$remote' -ErrorAction Stop | Out-Null\""
cleanup() { pc "-Command \"Remove-Item -LiteralPath '$remote' -Recurse -Force\""; }
trap cleanup EXIT
scp "${args[@]}" "$here/sign.ps1" "$host:$remote/"
command="-File $remote/sign.ps1 -Certificate $KUVO_WIN_CERT_SHA1"
if [[ $1 == --check ]]; then
    pc "$command -Check"
else
    cd "$1"
    files=(kuvo-box.exe kuvo-keeper.exe kuvo-starter.exe libunwind.dll)
    scp "${args[@]}" "${files[@]}" "$host:$remote/"
    pc "$command -Native"
    for file in "${files[@]}"; do scp "${args[@]}" "$host:$remote/$file" "$file"; done
fi
