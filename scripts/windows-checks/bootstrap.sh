# Sent as the SSH command. stdin is the checkout archive.
set -euo pipefail
umask 077
base=$HOME/kuvo-checks
[ ! -L "$base" ] || { echo "Refusing linked checks root: $base" >&2; exit 1; }
if [ "$1" = --cancel ]; then
    # The SSH connection can disappear without delivering a signal to WSL.
    # Stop only the namespace PID recorded by this particular run.
    name=$2
    [[ $name =~ ^[a-zA-Z0-9_-]+$ ]] || exit 1
    run=$base/$name
    [ ! -L "$run" ] || exit 1
    if [ -f "$run/namespace.pid" ]; then
        read -r pid < "$run/namespace.pid"
        if [[ $pid =~ ^[0-9]+$ ]] && [ -r "/proc/$pid/cmdline" ] &&
            [ "$(cat "/proc/$pid/comm")" = unshare ] &&
            tr '\0' '\n' < "/proc/$pid/cmdline" | grep -Fxq -- "$run"; then
            kill -KILL "$pid"
        fi
    fi
    for attempt in {1..20}; do
        [ -e "$run" ] || exit 0
        sleep 1
    done
    echo "Interrupted WSL run did not finish cleanup: $run" >&2
    exit 1
fi
if ps -eo pid,comm | awk '$2 ~ /^(kuvo-box|node|bun|opencode|MainThread)$/ { print; found=1 } END { exit !found }'; then
    echo 'Another WSL test process is running.' >&2
    exit 1
fi
mkdir -p "$base"
[[ $1 =~ ^[a-zA-Z0-9_-]+$ ]] || exit 1
run=$base/$1
mkdir "$run"
echo "Run: $run"
cleanup() {
    status=$?
    trap '' PIPE
    cd /
    du -sk -- "$run" | awk '{ print "Run footprint before cleanup: " $1 " KiB" }' || true
    rm -rf -- "$run" || { if [ "$status" -eq 0 ]; then status=1; fi; }
    printf 'Remaining in %s:\n' "$base"
    ls -A -- "$base"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir "$run/repo"
tar -xzf - -C "$run/repo"
[ -f "$run/repo/.windows-checks/ready" ] || { echo "Checkout staging failed." >&2; exit 1; }
bash "$run/repo/.windows-checks/wsl.sh" "$run" "$base/tools" "$2"
