#!/bin/bash
# Tests a Linux release as a person gets it: its own install.sh, run as `curl … | sh` runs it, with a
# web server on this computer in place of GitHub. Real: the script, its downloads, the box's program
# and its signature check, this computer's Kuvo (its keeper and all), and the launcher. Stand-ins: the
# app, which notes how it was opened, and crontab.
#
#   test-install.sh <release> <newer release> [<test key's public half>]
#
# Each is a folder as scripts/desktop-pc/test-linux-release.sh makes it. Run on Linux, WSL included, as
# an ordinary user with python3, git, curl and the libraries the app needs (libvulkan1). Everything happens in a home folder of its own, deleted at
# the end; the account's own Kuvo and crontab are never reached.
set -euo pipefail
(($# >= 2)) && [[ $(uname -s) == Linux && $(id -u) != 0 ]] || { awk 'NR > 1 && /^set -/ { exit } NR > 1' "$0" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd -P)
work=$(mktemp -d /tmp/kuvo-install.XXXXXXXX)
site=$work/site
mkdir -p "$site"
cp -R "$(cd "$1" && pwd -P)" "$site/old"
cp -R "$(cd "$2" && pwd -P)" "$site/new"
processor=$(uname -m)
file=Kuvo-linux-$processor.tar.gz
key=${3:-}
server=
home=
stop_kuvo() {
    # Only what this test's own home started, by the numbers it noted itself.
    for each in "$work"/home*/.kuvo-code; do
        [[ ! -x "$each/bin/kuvo-start" ]] || HOME=$(dirname "$each") sh "$each/bin/kuvo-start" off >/dev/null 2>&1 || true
    done
}
trap 'status=$?; set +e; stop_kuvo; [[ -z "$server" ]] || kill "$server"; ((status == 0)) || { echo "--- the last thing said:"; cat "$work/said"; echo "--- and Kuvo’s folder:"; find "$home/.kuvo-code" -maxdepth 2 2> /dev/null | head -20; chmod -R u+w "$work"; }; rm -rf -- "$work"' EXIT
fail() { echo "FAILED: $*" >&2; exit 1; }
step() { printf '  %s\n' "$*"; }
python3 -I "$here/install-test/server.py" "$site" "$work/port" & server=$!
for _ in {1..50}; do [[ -s "$work/port" ]] && break; sleep .1; done
port=$(cat "$work/port")
# The released script, with only where it downloads from changed.
script() { sed "s|^    from='.*'\$|    from='http://127.0.0.1:${2:-$port}/$1'|" "$site/${1#*/}/install.sh" > "$work/install-${1//\//-}.sh"; }
for each in old new cut/new slow/new; do script "$each"; done
old=$(sed -n "s/^    version='\(.*\)'\$/\1/p" "$site/old/install.sh") new=$(sed -n "s/^    version='\(.*\)'\$/\1/p" "$site/new/install.sh")
[[ -n "$old" && -n "$new" && "$old" != "$new" ]] || fail 'two versions are needed'

# A home folder of its own, with a name a menu entry has to quote.
fresh_home() {
    home="$work/home $1"
    mkdir -p "$home/tools" "$home/projects/site" "$home/.claude" "$home/.local/bin"
    echo mine > "$home/projects/site/index.html"
    echo '{}' > "$home/.claude/.credentials.json"
    printf '#!/bin/sh\n' > "$home/.local/bin/claude"
    # (crontab, for this home alone.)
    printf '#!/bin/sh\ntable="$(dirname "$0")/table"\ncase "$1" in -l) [ -f "$table" ] || { echo "no crontab for you" >&2; exit 1; }; cat "$table" ;; -) cat > "$table" ;; esac\n' > "$home/tools/crontab"
    chmod +x "$home/tools/crontab" "$home/.local/bin/claude"
    app="$home/.local/share/kuvo"
}
environment() {
    env -i PATH="${ONLY:-${TOOLS:+$TOOLS:}/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin}" HOME="$home" USER="$(id -un)" LANG=C.UTF-8 TERM=dumb DISPLAY="${SCREEN-:99}" \
        KUVO_TEST_UNINSTALL_TOOLS="$home/tools" KUVO_TEST_WSL_DESKTOP=1 ${key:+KUVO_TEST_RELEASE_KEY="$key"} "$@"
}
# What `curl … | sh -s -- <arguments>` does; what it ends with has to be the number given first.
run() {
    local want=$1 which=$2 got=0
    shift 2
    environment setsid -w sh -s -- "$@" < "$work/install-$which.sh" > "$work/said" 2>&1 || got=$?
    [[ $got == "$want" ]] || fail "install-$which.sh $*: ended with $got, not $want"
    [[ ! -e "$home/.kuvo-code-install" ]] || fail 'its download folder is still there'
}
typed() {
    local want=$1 which=$2 got=0 answers=()
    shift 2
    while [[ "$1" != -- ]]; do answers+=("$1"); shift; done
    shift
    environment python3 -I "$here/install-test/typed.py" "${answers[@]}" -- sh -c 'cat "$0" | sh -s -- "$@"' "$work/install-$which.sh" "$@" > "$work/said" 2>&1 || got=$?
    [[ $got == "$want" ]] || fail "install-$which.sh $*: ended with $got, not $want"
}
said() { grep -qF -- "$1" "$work/said" || fail "it didn’t say: $1"; }
opens() { [[ "$(cat "$app/current")" == "v_$1" ]] || fail "current is $(cat "$app/current"), not $1"; rm -f "$home/opened"; environment "$home/.local/bin/kuvo" kuvo-code://open; [[ "$(cat "$home/opened")" == "$1 kuvo-code://open" ]] || fail "Kuvo $1 didn’t open"; }
# Opened by the installer, which doesn't wait for it.
was_opened() { for _ in {1..50}; do grep -qx "$1 " "$home/opened" 2>/dev/null && return; sleep .1; done; fail "the installer didn’t open Kuvo $1"; }
nothing_installed() { [[ ! -e "$app" && ! -e "$home/.kuvo-code" && ! -e "$home/opened" && ! -L "$home/.local/bin/kuvo" && ! -e "$home/.local/share/applications/run.kuvo.code.desktop" ]] || fail 'something was installed'; }
theirs_stays() { [[ "$(cat "$home/projects/site/index.html")" == mine && -f "$home/.claude/.credentials.json" && -x "$home/.local/bin/claude" ]] || fail 'something of the person’s went'; }
# Sets this computer's Kuvo up, as the app does when it first opens.
set_up() { environment sh "$app/versions/$(cat "$app/current")/box-release/kuvo-install" new > "$work/said" 2>&1 || fail 'Kuvo couldn’t be set up'; said '"result":"done"'; said '"started":true'; echo kept > "$home/.kuvo-code/box/my-settings"; }

echo 'A script that’s cut short runs nothing'
fresh_home cut
length=$(wc -c < "$work/install-new.sh")
# (The last bytes one by one: that's where the call is.)
for at in $(seq 1 1499 "$length") $(seq $((length - 40)) $((length - 2))); do
    head -c "$at" "$work/install-new.sh" | environment sh -s -- > "$work/said" 2>&1 || true
    nothing_installed
    [[ ! -e "$site/asked" ]] || fail "cut at $at, it downloaded something"
done

echo 'A download that isn’t what was published installs nothing'
nothing_listens=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
script new "$nothing_listens"; run 1 new; said 'Check that this computer is online'; nothing_installed; step 'no network'
script new
run 1 cut-new; said 'The download was cut short'; nothing_installed; step 'cut in the middle'
cp -R "$site/new" "$site/byte"
python3 -I - "$site/byte/$file" <<'PYTHON'
import sys
with open(sys.argv[1], "r+b") as file:
    file.seek(0, 2); middle = file.tell() // 2; file.seek(middle); byte = file.read(1)[0]; file.seek(middle); file.write(bytes([byte ^ 1]))
PYTHON
script byte; run 1 byte; said 'isn’t the file Kuvo published'; nothing_installed; step 'one byte of the archive changed'
# One byte of the signed manifest, in an archive whose own SHA-256 the script names.
mkdir "$work/open" && cp -R "$site/new" "$site/manifest" && tar -xzf "$site/new/$file" -C "$work/open"
python3 -I - "$work/open/kuvo/box-release/boxes.json" <<'PYTHON'
import base64, json, sys
signed = json.load(open(sys.argv[1])); manifest = base64.b64decode(signed["manifest"])
assert json.loads(manifest)["kuvo"] in ("box/1", "box/2")
at = manifest.index(b'"sha256":"') + len(b'"sha256":"')
changed = bytearray(manifest); changed[at] = ord("0") if changed[at] != ord("0") else ord("1")
signed["manifest"] = base64.b64encode(bytes(changed)).decode(); json.dump(signed, open(sys.argv[1], "w"))
PYTHON
tar -czf "$site/manifest/$file" -C "$work/open" kuvo
script manifest
python3 -I - "$work/install-manifest.sh" "$site/manifest/$file" "$site/new/$file" <<'PYTHON'
import hashlib, sys
script, changed, before = sys.argv[1:]
text = open(script).read(); changed, before = open(changed, "rb").read(), open(before, "rb").read()
for old, new in ((hashlib.sha256(before).hexdigest(), hashlib.sha256(changed).hexdigest()), (f"bytes='{len(before)}'", f"bytes='{len(changed)}'")):
    assert text.count(old) == 1; text = text.replace(old, new)
open(script, "w").write(text)
PYTHON
run 1 manifest; said 'This copy of Kuvo is damaged'; nothing_installed; step 'one byte of the signed manifest changed'
run 1 manifest --server; said 'damaged'; nothing_installed; step 'the same, for a server'
mkdir "$work/full"
printf '#!/bin/sh\necho "Filesystem 1024-blocks Used Available Capacity Mounted on"\necho "/dev/sda1 1000000 950000 50000 95%% /"\n' > "$work/full/df"; chmod +x "$work/full/df"
rm -f "$site/asked"; TOOLS=$work/full run 1 new; said 'MB free in your home folder, and there’s 51 MB'; nothing_installed; [[ ! -e "$site/asked" ]] || fail 'it downloaded all the same'; step 'no space'
script new; sed "s|/new'\$|/nowhere'|" "$work/install-new.sh" > "$work/install-nowhere.sh"; run 1 nowhere; said 'didn’t hand out'; nothing_installed; step 'a server that answers without the file'
# Every tool but curl, and Ubuntu's snap of curl, which can't write into a hidden folder.
mkdir -p "$work/no-curl" "$work/snap/bin"
for each in /usr/local/bin/* /usr/bin/* /bin/*; do [[ ${each##*/} == curl || -e "$work/no-curl/${each##*/}" ]] || ln -s "$each" "$work/no-curl/${each##*/}"; done
printf '#!/bin/bash\nfor each; do case "$each" in */.*) echo "curl: (23) Failure writing output to destination" >&2; exit 23 ;; esac; done\nexec %s "$@"\n' "$(command -v curl)" > "$work/snap/bin/curl"; chmod +x "$work/snap/bin/curl"
fresh_home wget; ONLY=$work/no-curl run 0 new; said "Kuvo $new is installed."; step 'with wget, where there’s no curl'
fresh_home snap; TOOLS=$work/snap/bin run 0 new; said "Kuvo $new is installed."; step 'with Ubuntu’s snap of curl'

echo 'An install that’s stopped leaves nothing, and one at a time goes on'
# Started as a terminal starts it, in a group of its own, which Ctrl-C goes to.
# (bash has what it starts beside itself ignore Ctrl-C.)
started() {
    rm -f "$work/group"
    environment python3 -I -c 'import os, signal, sys; signal.signal(signal.SIGINT, signal.SIG_DFL); os.setsid(); open(sys.argv[1], "w").write(str(os.getpid())); os.execvp("sh", ["sh", "-s", "--"])' "$work/group" < "$work/install-$1.sh" > "$work/said" 2>&1 & stopping=$!
    until [[ -s "$work/group" ]]; do sleep .05; done
}
press() { local ended=0; kill "-$1" -- "-$(cat "$work/group")"; wait "$stopping" 2> /dev/null || ended=$?; [[ $1 == KILL || $ended == 130 ]] || fail "stopped, it ended with $ended"; }
fresh_home stopped
started slow-new; until [[ -s "$home/.kuvo-code-install/$file" ]]; do sleep .05; done
run_busy=0; environment sh -s -- < "$work/install-new.sh" > "$work/busy" 2>&1 || run_busy=$?
[[ $run_busy == 1 ]] && grep -q 'being installed here already' "$work/busy" || fail 'a second one went on'
press INT; nothing_installed; [[ ! -e "$home/.kuvo-code-install" ]] || fail 'its download is still there'; step 'stopped in its download, with a second one refused'
started new; until compgen -G "$app/versions/*.new" > /dev/null; do kill -0 "$stopping" 2> /dev/null || fail 'it was done too soon to stop'; done
press INT; nothing_installed; [[ ! -e "$home/.kuvo-code-install" && ! -e "$home/.local/share/run.kuvo.code.changing" ]] || fail 'something of it is left'; step 'stopped as it copied its files'
started slow-new; until [[ -s "$home/.kuvo-code-install/$file" ]]; do sleep .05; done; press KILL
run 0 new; said "Kuvo $new is installed."; step 'killed, and cleared away by the next one'

echo 'Install, again, update, and an older one refused'
fresh_home app
run 0 old; said "Kuvo $old is installed."; was_opened "$old"; opens "$old"
grep -qxF "Exec=\"$app/kuvo\" %u" "$home/.local/share/applications/run.kuvo.code.desktop" || fail 'its menu entry'
step 'installed'
set_up; step 'this computer’s Kuvo set up and running'
rm "$app/versions/v_$old/kuvo"; run 0 old; said "Kuvo $old is installed again."; opens "$old"; step 'again: repaired'
# (The app open, as a person has it.)
environment cp "$(command -v sleep)" "$app/versions/v_$old/kuvo.real" && mv "$app/versions/v_$old/kuvo.real" "$app/versions/v_$old/kuvo"
environment "$app/versions/v_$old/kuvo" 300 & open=$!
run 0 new; said "Kuvo was updated from $old to $new."; was_opened "$new"
! kill -0 "$open" 2>/dev/null || fail 'the old version is still open'
wait "$open" 2>/dev/null || true
opens "$new"; [[ "$(ls "$app/versions")" == "v_$new" ]] || fail 'the old version is still there'; step 'updated, with the app open'
run 3 old; said "A newer Kuvo ($new) is installed here"; opens "$new"; step 'an older one refused'
run 1 cut-new; run 1 byte; opens "$new"; step 'a bad download leaves the one that’s there'
[[ -f "$home/.kuvo-code/box/my-settings" ]] || fail 'its data went'
! environment sh "$app/versions/v_$new/box-release/kuvo-install" new > "$work/said" 2>&1 || fail 'a second Kuvo was set up'
run 0 new --server; said 'is running on this server'; step 'and --server where Kuvo is set up leaves it running'

echo 'Uninstall'
run 1 new --uninstall; said '--keep-data'; opens "$new"; step 'with no one to ask, it says how'
typed 0 new 'Enter to cancel: =' -- --uninstall; said 'Remove Kuvo, Keep Data'; said 'All Data'; said 'Nothing was removed.'; opens "$new"; step 'cancelled'
typed 0 new 'Enter to cancel: =1' -- --uninstall; said 'Kuvo was removed from'
[[ ! -e "$app" && ! -L "$home/.local/bin/kuvo" ]] || fail 'the app is still there'
[[ -f "$home/.kuvo-code/box/my-settings" ]] || fail 'its data went'
# (Its line in crontab goes only from an account's own: the keeper isn't told of a test's stand-in.)
[[ -f "$home/.kuvo-code/run/off" ]] || fail 'it would start again'
theirs_stays; step 'Keep Data'
rm -f "$home/opened"; run 0 new; was_opened "$new"; set_up; step 'installed again, with the data that was kept'
git init -q "$home/projects/app" && git -C "$home/projects/app" -c user.name=t -c user.email=t@example.invalid commit -q --allow-empty -m first
git -C "$home/projects/app" worktree add -q "$home/.kuvo-code/data/opencode/worktree/p/tree" 2> /dev/null && echo work > "$home/.kuvo-code/data/opencode/worktree/p/tree/unsaved"
run 1 new --uninstall --all-data; said 'uncommitted changes'; [[ -f "$home/.kuvo-code/data/opencode/worktree/p/tree/unsaved" ]] || fail 'uncommitted work went unasked'; step 'uncommitted work isn’t erased unasked'
typed 0 new 'Enter to cancel: =2' 'Enter to cancel: =yes' -- --uninstall; said 'Kuvo was removed from'
left=$(find "$home" -iname '*kuvo*' -not -path "$home/projects/*")
[[ -z "$left" ]] || fail "All Data left: $left"
[[ -d "$home/projects/app/.git" ]] || fail 'the project went'; theirs_stays; step 'All Data'
# (Removed as soon as it's set up, while its keeper still checks its files, which puts back what it misses.)
for _ in 1 2 3; do
    rm -f "$home/opened"; run 0 new; was_opened "$new"; set_up; run 0 new --uninstall --all-data; sleep 1
    left=$(find "$home" -iname '*kuvo*' -not -path "$home/projects/*"); [[ -z "$left" ]] || fail "removed at once, it left: $left"
done; step 'All Data, as soon as it’s set up'
# What a person put there that Kuvo may not delete: said, and never "nothing is left".
rm -f "$home/opened"; run 0 new; was_opened "$new"; set_up; mkdir -p "$home/.kuvo-code/locked/in"; echo x > "$home/.kuvo-code/locked/in/file"; chmod 500 "$home/.kuvo-code/locked/in"
run 1 new --uninstall --all-data; said 'but not all of it'; said 'stays'; ! grep -q 'is gone' "$work/said" || fail 'it said all of it is gone'
[[ ! -e "$app" && ! -e "$home/.kuvo-code" ]] || fail 'the rest is still there'
chmod -R u+w "$home/.kuvo-code-removal-receipts"; run 0 new --uninstall; left=$(find "$home" -iname '*kuvo*' -not -path "$home/projects/*"); [[ -z "$left" ]] || fail "the second time left: $left"; step 'what can’t be deleted is said, and goes the next time'
run 0 new --uninstall; said 'Kuvo isn’t installed here.'
run 0 new; mkdir -p "$home/.kuvo-code/desktop"; echo mine > "$home/.kuvo-code/desktop/settings.json"; run 0 new --uninstall --keep-data
[[ ! -e "$app" && -f "$home/.kuvo-code/desktop/settings.json" ]] || fail 'the app alone, its settings kept'
run 0 new; run 0 new --uninstall --all-data; [[ ! -e "$app" && ! -e "$home/.kuvo-code" ]] || fail 'the app alone'; step 'an app that never set Kuvo up'

echo 'What isn’t Kuvo’s is left alone'
fresh_home theirs
echo 'another program' > "$home/.local/bin/kuvo"
run 0 new; said 'is another program’s, and stays'
run 0 new --uninstall --keep-data
[[ "$(cat "$home/.local/bin/kuvo")" == 'another program' && ! -e "$app" ]] || fail 'somebody else’s ~/.local/bin/kuvo'; step 'somebody else’s ~/.local/bin/kuvo'
mkdir -p "$app"; echo notes > "$app/notes"; run 1 new; said 'isn’t Kuvo’s'; [[ "$(cat "$app/notes")" == notes ]] || fail 'somebody else’s folder'; step 'somebody else’s ~/.local/share/kuvo'

echo 'A server'
fresh_home server
run 1 new --server; said 'no terminal here'; nothing_installed; step 'with no terminal to type the code in'
typed 1 new 'Setup code: =not-a-code' 'Setup code: =kuvo-add-1.AAAA' 'Setup code: =' -- --server; said 'Enter the installer code'
[[ ! -e "$home/.local/share/kuvo" && ! -e "$home/.kuvo-code/bin" ]] || fail 'a wrong code installed something'; step 'a wrong code installs nothing'
# (A code as a setup makes one, whose relay is where nothing listens.)
code() { python3 -I -c 'import base64, json, sys; print("kuvo-add-1." + base64.urlsafe_b64encode(json.dumps({"expires": int(sys.argv[1]), "setup": "set_" + "a" * 22, "relay": "ws://127.0.0.1:" + sys.argv[2], "address": "A" * 22, "primary": "A" * 43, "token": "t" * 32}).encode()).decode().rstrip("="))' "$1" "$nothing_listens"; }
typed 1 new "Setup code: =$(code 1000)" 'Setup code: =' -- --server; said 'This installer code has expired'
[[ ! -e "$home/.kuvo-code/bin" ]] || fail 'an old code installed something'; step 'a code whose time is over installs nothing'
later=$((($(date +%s) + 900) * 1000))
typed 1 old "Setup code: =$(code "$later")" -- --server; said 'relay'
typed 1 new "Setup code: =$(code "$later")" -- --server; said 'relay'; step 'one that couldn’t join is gone on with by the next release'
run 0 new --uninstall --all-data; [[ ! -e "$home/.kuvo-code" ]] || fail 'the unfinished server'; step 'and removed whole'
echo 'Where it can’t be installed'
SCREEN= ; if [[ ! -d /usr/share/xsessions && ! -d /usr/share/wayland-sessions ]]; then run 1 new; said '--server'; step 'no desktop: it says how to add a server'; fi; unset SCREEN
run 2 new --serve; run 2 new --all-data; step 'asked wrongly'
echo 'All passed.'
