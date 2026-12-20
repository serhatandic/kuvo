#!/bin/bash
# A server added with one command, for real: an ordinary account on a system without a screen runs the
# release's own install.sh with --server in a terminal, types the setup code of a main computer, and
# becomes one of its computers. Then it's run again, with cron too, started again after it was stopped,
# removed with its data kept and added again with that, and removed whole. Nothing is a stand-in but GitHub and the relay, both on this computer.
#
#   test-server-install.sh <release> <kuvo-box> [<folder for what the terminal showed>]
#
# <release> as test-linux-release.sh makes it, signed with the key <kuvo-box> and its own programs trust
# (it's the account's real home, where no other key counts). Both boxes need debug assertions for
# the loopback setup service. Run as root in a container that's thrown
# away (Debian's, with node 24, python3 and apt), from a checkout: it makes an account and installs cron.
set -euo pipefail
[[ $# -ge 2 && $(id -u) == 0 && -f /.dockerenv ]] || { awk 'NR > 1 && /^set -/ { exit } NR > 1' "$0" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd -P)
release=$(cd "$1" && pwd -P) box=$(realpath "$2") shown=${3:-}
work=$(mktemp -d); chmod 755 "$work"
mkdir "$work/site" "$work/main"; ln -s "$release" "$work/site/new"
fail() { echo "FAILED: $*" >&2; [[ ! -f "$work/said" ]] || cat "$work/said" >&2; exit 1; }
useradd -m -s /bin/bash sam; useradd -m -s /bin/bash main; chown main "$work/main" "$work/site"
home=/home/sam
as() { local who=$1; shift; setpriv --reuid "$who" --regid "$who" --init-groups env -i PATH=/usr/local/bin:/usr/bin:/bin HOME="/home/$who" USER="$who" LANG=C.UTF-8 TERM=xterm "$@"; }
# (Served as files are, through the link.)
cp -RL "$work/site/new" "$work/site/release"; rm "$work/site/new"
as main python3 -I "$here/install-test/server.py" "$work/site" "$work/main/port" &
mkfifo "$work/ends"; as main KUVO_BOX_BIN="$box" node "$here/install-test/main-computer.mjs" "$work/main" < "$work/ends" > "$work/main.log" 2>&1 &
exec 9> "$work/ends"
for _ in {1..300}; do [[ -s "$work/main/code" && -s "$work/main/port" ]] && break; sleep .2; done
[[ -s "$work/main/code" ]] || { cat "$work/main.log"; fail 'the main computer didn’t start'; }
sed "s|^    from='.*'\$|    from='http://127.0.0.1:$(cat "$work/main/port")/release'|" "$release/install.sh" > "$work/install.sh"; chmod 644 "$work/install.sh"
run() {
    local name=$1; shift
    local answers=(); while [[ "$1" != -- ]]; do answers+=("$1"); shift; done; shift
    as sam KUVO_TEST_SETUP_PORT="$(cat "$work/main/setup-port")" python3 -I "$here/install-test/typed.py" "${answers[@]}" -- sh -c 'cat "$0" | sh -s -- "$@"' "$work/install.sh" "$@" > "$work/said" 2>&1 9>&- || fail "$name: ended with $?"
    [[ -z "$shown" ]] || cp "$work/said" "$shown/$name.txt"
}
said() { grep -qF -- "$1" "$work/said" || fail "it didn’t say: $1"; }
listed() { for _ in {1..120}; do grep -qx "$(uname -n) $1" "$work/main/computers" && return; sleep .5; done; cat "$work/main/computers"; fail "the main computer doesn’t list it as $1"; }
runs() { pgrep -u sam -f "$home/.kuvo-code/bin/kuvo-box serve" > /dev/null; }

run server "Setup code: =$(cat "$work/main/code")" -- --server
said 'it’s one of your computers now'; said 'cron starts it, and isn’t running here'
listed connected; runs || fail 'it ended with its terminal'
[[ -z "$(find "$home" -maxdepth 4 -name '*.desktop' -o -maxdepth 4 -path '*/.local/share/kuvo')" ]] || fail 'the app was installed too'
echo '  joined, and runs on once its terminal is closed'
! ps -eo args | grep -F -f "$work/main/code" | grep -qvE 'grep|typed.py' || fail 'the code can be seen among the processes'
DEBIAN_FRONTEND=noninteractive apt-get -qq install -y --no-install-recommends cron > /dev/null 2>&1; cron 9>&-
run again -- --server; said 'is running on this server'; ! grep -q 'cron' "$work/said" || fail 'cron runs now'
crontab -u sam -l | grep -q kuvo-start || fail 'it won’t start after a restart'
echo '  again: checked, and it starts after a restart now that cron runs'
# (By the numbers Kuvo noted: its keeper, its updater, then what it keeps running.)
note() { python3 -I -c 'import json, sys; noted = json.load(open(sys.argv[1])); print(noted if isinstance(noted, int) else noted["pid"])' "$home/.kuvo-code/run/$1" 2> /dev/null; }
crontab -u sam -r
for each in box.pid keeper-updater-owner serve.json; do ! number=$(note "$each") || kill "$number" || true; done
for _ in {1..60}; do runs || break; sleep .5; done; ! runs || fail 'it didn’t stop'
run started -- --server; said 'is running on this server'; runs || fail 'it wasn’t started'; listed connected
echo '  stopped, and started again by the script'
# (What a computer that lost its power leaves: numbers that are other programs' by now.)
crontab -u sam -r; for each in box.pid keeper-updater-owner serve.json; do ! number=$(note "$each") || kill "$number" || true; done
for _ in {1..60}; do runs || break; sleep .5; done; ! runs || fail 'it didn’t stop'
as sam sh -c "echo $$ > '$home/.kuvo-code/run/link.pid'"
run lost-power -- --server; said 'is running on this server'; runs || fail 'it said it runs, and it doesn’t'; listed connected
echo '  started again after its power was lost'
as sam sh -c "echo kept > '$home/.kuvo-code/box/my-settings'"
run kept 'Enter to cancel: =1' -- --uninstall; said 'Kuvo was removed from'; ! runs || fail 'it runs on'
for _ in {1..40}; do ! grep -q "^$(uname -n) " "$work/main/computers" && break; sleep .5; done
! grep -q "^$(uname -n) " "$work/main/computers" || fail 'it’s still one of the main computer’s'
rm "$work/main/code"; for _ in {1..100}; do [[ -s "$work/main/code" ]] && break; sleep .2; done
run added-again "Setup code: =$(cat "$work/main/code")" -- --server; said 'its data kept'; said 'it’s one of your computers now'
listed connected; [[ $(cat "$home/.kuvo-code/box/my-settings") == kept && ! -e "$home/.kuvo-code/trash" ]] || fail 'its data was set aside'
echo '  removed with its data kept, and added again with it'
# (The same while it isn't running, with numbers of its own that are another account's programs by now:
# its other computers aren't told, and it's added again with a code all the same.)
crontab -u sam -r || true; for each in box.pid keeper-updater-owner serve.json; do ! number=$(note "$each") || kill "$number" || true; done
for _ in {1..60}; do runs || break; sleep .5; done; ! runs || fail 'it didn’t stop'
as sam sh -c "for each in link.pid repair.pid box.pid; do echo $$ > '$home/.kuvo-code/run/'\$each; done"
run kept-stopped 'Enter to cancel: =1' -- --uninstall; said 'from their Computers afterwards'; said 'Kuvo was removed from'; ! runs || fail 'it runs on'
rm "$work/main/code"; for _ in {1..100}; do [[ -s "$work/main/code" ]] && break; sleep .2; done
run added-after "Setup code: =$(cat "$work/main/code")" -- --server; said 'its data kept'; said 'it’s one of your computers now'
listed connected; [[ $(cat "$home/.kuvo-code/box/my-settings") == kept && ! -e "$home/.kuvo-code/trash" ]] || fail 'its data was set aside'
echo '  the same while it wasn’t running'
run removed 'Enter to cancel: =2' -- --uninstall; said 'Kuvo was removed from'
# (The one that was removed while it wasn't running is the person's to remove there, as it said.)
of_main() { grep -c "^$(uname -n) " "$work/main/computers" || true; }
for _ in {1..40}; do [[ $(of_main) == 1 ]] && break; sleep .5; done
[[ $(of_main) == 1 ]] && ! grep -qx "$(uname -n) connected" "$work/main/computers" || { cat "$work/main/computers"; fail 'it’s still one of the main computer’s'; }
left=$(find "$home" /tmp -user sam -iname '*kuvo*' 2> /dev/null); [[ -z "$left" ]] || fail "it left $left"
! crontab -u sam -l 2> /dev/null | grep -i kuvo || fail 'it left its line in crontab'
# (Its keeper looks again every fifteen seconds, and ends once the folder is gone.)
for _ in {1..40}; do pgrep -u sam -f kuvo > /dev/null || break; sleep 1; done
! pgrep -u sam -f -a kuvo || fail 'something of it still runs'
echo '  removed: out of the setup, and nothing of it left'
exec 9>&-; kill %1; wait %2 || true
echo 'All passed.'
