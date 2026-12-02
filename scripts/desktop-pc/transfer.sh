#!/bin/bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
work=$1 target=$2 commit=$3 clean=$4 exe=$5 version=$6
ssh_args=(-o BatchMode=yes -i "$KUVO_PC_KEY")
host=$KUVO_PC_HOST
remote='.kuvo-code/desktop-build'
ssh "${ssh_args[@]}" "$host" 'powershell -NoProfile -Command "if ($env:USERNAME -ne '\''kuvo'\'') { throw '\''Use the kuvo account'\'' }; New-Item -ItemType Directory -Force $env:USERPROFILE\.kuvo-code\desktop-build | Out-Null"'
scp "${ssh_args[@]}" "$work/source.tar.gz" "$here/build.ps1" "$here/build-linux.sh" "$here/setup-linux-arm64.sh" "$host:$remote/"
ssh "${ssh_args[@]}" "$host" "powershell -NoProfile -ExecutionPolicy Bypass -File $remote/build.ps1 $target $commit $clean $version"
scp "${ssh_args[@]}" "$host:$remote/$target-$commit/$exe" "$work/kuvo/$exe"
