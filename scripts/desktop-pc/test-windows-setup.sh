#!/bin/bash
# Tests a built KuvoSetup on the Windows build host, start to finish, in a Windows account made for the
# run and gone after it: install, a turn, links, repair, update, and uninstalling both ways with nothing
# of Kuvo left (setup-test/steps.ps1). Run it before each release, on the setup that's released:
#
#   KUVO_WIN_HOST=kuvo@host KUVO_WIN_KEY=key scripts/desktop-pc/test-windows-setup.sh KuvoSetup-x64.exe [newer KuvoSetup-x64.exe]
#
# The build account must be signed in at the PC: the windows open on its desktop. Nothing of that
# account's own is touched, and no setting of the PC's is changed.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
[[ $# -ge 1 && $# -le 2 && -n "${KUVO_WIN_HOST:-}" ]] || { sed -n '2,12p' "$0" >&2; exit 2; }
for setup in "$@"; do [[ -s "$setup" ]] || { echo "No setup at $setup" >&2; exit 2; }; done
if [[ -z "${KUVO_SETUP_TEST_LANE:-}" ]]; then
    export KUVO_SETUP_TEST_LANE=1
    exec "${KUVO_HEAVY_SH:-$here/../heavy.sh}" pc bash "$0" "$@"
fi
host=$KUVO_WIN_HOST
[[ "$host" == *@* ]] || host="kuvo@$host"
ssh_args=(-o BatchMode=yes -i "${KUVO_WIN_KEY:-$HOME/.ssh/id_ed25519_wintest}")
folder='C:\ProgramData\kuvo-setup-test'
scripts='C:\ProgramData\kuvo-setup-test-scripts'
on_pc() { ssh -n "${ssh_args[@]}" "$host" "$@"; }
run() { on_pc "powershell -NoProfile -ExecutionPolicy Bypass -File $scripts\\$*"; }
finish() {
    status=$?
    if run "account.ps1 remove $folder"; then
        if [[ -z "$saved" ]] || run "rules.ps1 compare $scripts\\rules.txt"; then on_pc "rmdir /s /q $scripts" || true; else status=1; fi
    else
        echo "The test account may still be on the PC. There, run: powershell -ExecutionPolicy Bypass -File $scripts\\account.ps1 remove $folder, then delete $scripts." >&2
        status=1
    fi
    exit "$status"
}
# (A run that found rules gone left their list here, and it's the only one: it stays until they're back.)
if on_pc "if not exist $scripts\\rules.txt exit 1"; then
    run "rules.ps1 compare $scripts\\rules.txt" || { echo "An earlier run left these. Put them back, or delete $scripts on the PC." >&2; exit 1; }
fi
saved=
on_pc "if exist $scripts rmdir /s /q $scripts" && on_pc "mkdir $scripts"
trap finish EXIT
scp -q "${ssh_args[@]}" "$here"/setup-test/* "$host:C:/ProgramData/kuvo-setup-test-scripts/"
run "rules.ps1 save $scripts\\rules.txt"
saved=1
run "account.ps1 make $folder"
on_pc "copy /y $scripts\\codex.* $folder\\shared >nul"
scp -q "${ssh_args[@]}" "$1" "$host:C:/ProgramData/kuvo-setup-test/shared/KuvoSetup.exe"
if [[ $# -eq 2 ]]; then scp -q "${ssh_args[@]}" "$2" "$host:C:/ProgramData/kuvo-setup-test/shared/KuvoSetup-newer.exe"; fi
run "session.ps1 $folder $scripts\\steps.ps1"
