#!/bin/bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
work=$1 target=$2 commit=$3 clean=$4 exe=$5 version=$6
ssh_args=(-o BatchMode=yes -i "$KUVO_PC_KEY")
host=$KUVO_PC_HOST
certificate=${KUVO_WIN_CERT_SHA1:-unsigned}
[[ "$certificate" == unsigned || "$certificate" =~ ^[a-fA-F0-9]{40}$ ]] || { echo 'Invalid Windows certificate thumbprint.' >&2; exit 1; }
remote='.kuvo-code/desktop-build'
ssh "${ssh_args[@]}" "$host" 'powershell -NoProfile -Command "if ($env:USERNAME -ne '\''kuvo'\'') { throw '\''Use the kuvo account'\'' }; New-Item -ItemType Directory -Force $env:USERPROFILE\.kuvo-code\desktop-build | Out-Null"'
scp "${ssh_args[@]}" "$work/source.tar.gz" "$here/build.ps1" "$here/sign.ps1" "$here/build-linux.sh" "$here/setup-linux-arm64.sh" "$host:$remote/"
# The setup is built there, round the app and the release it carries.
setup=0
if [[ "$target" == windows-* && -d "$work/kuvo/box-release" ]]; then
    setup=1
    tar -czf "$work/box-release.tar.gz" -C "$work/kuvo" box-release
    scp "${ssh_args[@]}" "$work/box-release.tar.gz" "$host:$remote/"
    ssh "${ssh_args[@]}" "$host" "cd $(printf '%s' "$remote" | tr / '\\\\') && (if exist $target-$commit\\app rmdir /s /q $target-$commit\\app) && mkdir $target-$commit\\app && tar -xzf box-release.tar.gz -C $target-$commit\\app && del box-release.tar.gz"
fi
ssh "${ssh_args[@]}" "$host" "powershell -NoProfile -ExecutionPolicy Bypass -File $remote/build.ps1 $target $commit $clean $version $setup $certificate"
# (With a setup, the app as it's signed and packed in it.)
scp "${ssh_args[@]}" "$host:$remote/$target-$commit/$( ((setup)) && echo app/ )$exe" "$work/kuvo/$exe"
if ((setup)); then
    scp "${ssh_args[@]}" "$host:$remote/$target-$commit/app/launcher.exe" "$work/kuvo/launcher.exe"
    scp "${ssh_args[@]}" "$host:$remote/$target-$commit/KuvoSetup.exe" "$work/KuvoSetup.exe"
fi
