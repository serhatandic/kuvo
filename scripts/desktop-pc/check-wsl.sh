#!/bin/bash
# Called by check-install.sh inside a fresh user and network namespace.
set -euo pipefail
cd "$(dirname "$0")"
media=$PWD
[[ $(ip -o link | wc -l) == 1 ]] || exit 1
ip link set lo up
work=$(mktemp -d /tmp/kuvo-release.XXXXXXXX)
export HOME="$work/home"
mkdir -p "$HOME/tools" "$work/site"
cd "$work"
cleanup() {
    if [[ -x "$HOME/.kuvo-code/bin/kuvo-start" ]]; then sh "$HOME/.kuvo-code/bin/kuvo-start" off || true; fi
    if [[ -n "${server:-}" ]]; then kill "$server" 2>/dev/null || true; fi
    rm -rf -- "$work"
}
trap cleanup EXIT
cat >"$HOME/tools/crontab" <<'CRON'
#!/bin/sh
table="$(dirname "$0")/table"
case "$1" in
    -l)
        if [ ! -f "$table" ]; then
            echo "no crontab for $(id -un)" >&2
            exit 1
        fi
        cat "$table" ;;
    -) cat > "$table" ;;
esac
CRON
chmod +x "$HOME/tools/crontab"
cp "$media/Kuvo-linux-x86_64.tar.gz" "$work/site/"
python3 -I -m http.server 8795 --bind 127.0.0.1 --directory "$work/site" >"$work/server.log" 2>&1 &
server=$!
# Keep the version, sizes and checksums. Only change the archive download base.
sed "s|^    from='.*'$|    from='http://127.0.0.1:8795'|" "$media/install.sh" >install.sh
export KUVO_TEST_UNINSTALL_TOOLS="$HOME/tools" KUVO_TEST_WSL_DESKTOP=1 KUVO_TEST_RELAY=ws://127.0.0.1:9 KUVO_TEST_NO_PEERS=1 KUVO_TEST_PRICE_FEEDS=off
export KUVO_TEST_RELEASE_FEED=http://127.0.0.1:8795/boxes.json KUVO_TEST_RELEASES=http://127.0.0.1:8795
if [[ -s "$media/keys.json" ]]; then
    KUVO_TEST_RELEASE_KEY=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["release"])' "$media/keys.json")
    export KUVO_TEST_RELEASE_KEY
fi
curl --retry 3 --retry-connrefused -fsS http://127.0.0.1:8795/ -o /dev/null
setsid -w sh -s <install.sh
app="$HOME/.local/share/kuvo"
[[ $(cat "$app/current") == "v_$1" ]] || exit 1
bin="$app/versions/v_$1"
"$bin/box-release/kuvo-install-bin" selftest
timeout 150 "$bin/kuvo" --selftest
