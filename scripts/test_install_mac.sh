#!/bin/bash
# Tests install.sh on a Mac as a person gets it, run as `curl … | sh` runs it, with a web server on this
# Mac in place of GitHub. Real: the script, its download, the unpacking and Apple's signature checks.
# Stand-ins: the app, `open`, which notes what it was given, and the Applications folder. This Mac's own
# Kuvo and Applications are never reached.
#
#   scripts/test_install_mac.sh [<app-<version>-aarch64-apple-darwin.zip of a real release>]
#
# With a released app, it's also installed through the check of Kuvo's Developer ID and Apple's notarization.
set -euo pipefail
[[ $(uname -s) == Darwin ]] || { echo 'This runs on a Mac.' >&2; exit 2; }
cd "$(dirname "$0")/.."
real=${1:-}
work=$(mktemp -d "${TMPDIR:-/tmp}/kuvo-install.XXXXXXXX")
server=
disk=
proxy=
trap 'status=$?; set +e; [[ -z "$disk" ]] || hdiutil detach -quiet "$disk"; for each in $server $proxy; do kill "$each"; done; ((status == 0)) || { echo "--- the last thing said:"; cat "$work/said"; }; rm -rf -- "$work"' EXIT
fail() { echo "FAILED: $*" >&2; exit 1; }
step() { printf '  %s\n' "$*"; }
site=$work/site tools=$work/tools
mkdir -p "$site/good" "$site/byte" "$site/altered" "$tools"
team=$(sed -n 's/^TEAM = "\(.*\)"$/\1/p' scripts/linux-installer.py)

# A bundle with the app's identifier and a program of its own, signed for this Mac alone.
bundle() {
    mkdir -p "$1/Contents/MacOS" "$1/Contents/Resources"
    cp /usr/bin/true "$1/Contents/MacOS/kuvo"
    # (Of a size that a download of it can be stopped in.)
    head -c 2000000 /dev/urandom > "$1/Contents/Resources/noise"
    plutil -create xml1 "$1/Contents/Info.plist"
    plutil -insert CFBundleIdentifier -string "${3:-run.kuvo.code}" "$1/Contents/Info.plist"
    plutil -insert CFBundleShortVersionString -string "$2" "$1/Contents/Info.plist"
    plutil -insert CFBundleExecutable -string kuvo "$1/Contents/Info.plist"
    plutil -insert CFBundlePackageType -string APPL "$1/Contents/Info.plist"
    codesign --force --sign - "$1" 2>/dev/null
}
zip=app-9.9.9-aarch64-apple-darwin.zip
bundle "$work/new/Kuvo.app" 9.9.9
ditto -c -k --keepParent "$work/new/Kuvo.app" "$site/good/$zip"
python3 -I - "$site/good/$zip" "$site/byte/$zip" <<'PYTHON'
import sys
data = bytearray(open(sys.argv[1], "rb").read()); data[len(data) // 2] ^= 1; open(sys.argv[2], "wb").write(data)
PYTHON
# (Changed after it was signed, in a download whose own SHA-256 the script names.)
cp -R "$work/new" "$work/altered"
plutil -replace CFBundlePackageType -string XXXX "$work/altered/Kuvo.app/Contents/Info.plist"
ditto -c -k --keepParent "$work/altered/Kuvo.app" "$site/altered/$zip"
python3 -I scripts/desktop-pc/install-test/server.py "$site" "$work/port" & server=$!
for _ in {1..50}; do [[ -s "$work/port" ]] && break; sleep .1; done
port=$(cat "$work/port")

# The script as a release writes it, for the download $2 whose bytes are $3's, with this test's Applications.
script() {
    local version=${5:-9.9.9}
    sed -e "s|'@VERSION@'|'$version'|; s|'@FROM@'|'http://127.0.0.1:$port/$2'|; s|'@SUM_MAC@'|'$(shasum -a 256 < "$3" | cut -c 1-64)'|; s|'@BYTES_MAC@'|'$(wc -c < "$3" | tr -d ' ')'|" \
        -e "s|'@UNPACKED_MAC@'|'3000000'|; s|'@NEEDS_MAC@'|'26.0'|; s|'@TEAM_MAC@'|'$4'|; s|^    apps=/Applications\$|    apps='$work/Applications'|" gpui/scripts/linux/install.sh > "$work/install-$1.sh"
    grep -qF "apps='$work/Applications'" "$work/install-$1.sh" && ! grep -q '=/Applications' "$work/install-$1.sh" || fail 'the script would use this Mac’s Applications'
}
script good good "$site/good/$zip" ''
script byte byte "$site/good/$zip" ''
script cut cut/good "$site/good/$zip" ''
script slow slow/good "$site/good/$zip" ''
script gone gone "$site/good/$zip" ''
script altered altered "$site/altered/$zip" ''
script stranger good "$site/good/$zip" "$team"

printf '#!/bin/sh\necho "$*" >> "%s/opened"\n' "$work" > "$tools/open"
chmod +x "$tools/open"
fresh() {
    rm -rf "$work/home" "$work/Applications" "$work/opened"
    mkdir -p "$work/home" "$work/Applications"
}
environment() { env -i PATH="${TOOLS:+$TOOLS:}$tools:/usr/bin:/bin:/usr/sbin:/sbin" HOME="$work/home" USER="$(id -un)" LANG=en_US.UTF-8 TERM=dumb ${PROXY:+http_proxy="$PROXY" https_proxy="$PROXY"} "$@"; }
# (sh is bash here, and dash is on every Mac too.)
run() {
    local want=$1 which=$2 got=0
    shift 2
    environment "${SHELL_OF:-sh}" -s -- "$@" < "$work/install-$which.sh" > "$work/said" 2>&1 || got=$?
    [[ $got == "$want" ]] || fail "install-$which.sh $*: ended with $got, not $want"
    [[ ! -e "$work/home/.kuvo-code-install" ]] || fail 'its download folder is still there'
}
said() { grep -qF -- "$1" "$work/said" || fail "it didn’t say: $1"; }
opened() { [[ "$(cat "$work/opened" 2>/dev/null)" == "$1" ]] || fail "it opened: $(cat "$work/opened" 2>/dev/null)"; }
nothing_installed() { [[ -z "$(ls -A "$work/Applications")" && ! -e "$work/home/Applications" && ! -e "$work/opened" ]] || fail 'something was installed'; }
version_of() { plutil -extract CFBundleShortVersionString raw -o - "$1/Contents/Info.plist"; }

echo 'Installed'
for shell in sh dash; do
    fresh; SHELL_OF=$shell run 0 good; said 'Kuvo 9.9.9 is installed'; opened "$work/Applications/Kuvo.app"
    [[ $(version_of "$work/Applications/Kuvo.app") == 9.9.9 ]] && codesign --verify --strict "$work/Applications/Kuvo.app" || fail 'the app isn’t whole'
    step "in Applications, with $shell"
done
fresh; chmod 500 "$work/Applications"; run 0 good; chmod 700 "$work/Applications"; opened "$work/home/Applications/Kuvo.app"; step 'in the person’s own Applications, where they can’t change the Mac’s'

echo 'A Kuvo that’s there is only opened'
for version in 0.7.2 9.9.9 10.0.0; do
    fresh; rm -f "$site/asked"; bundle "$work/Applications/Kuvo.app" "$version"; run 0 good
    said "Kuvo $version is on this Mac already"; opened "$work/Applications/Kuvo.app"
    [[ $(version_of "$work/Applications/Kuvo.app") == "$version" && ! -e "$site/asked" ]] || fail 'it was changed'
done; step 'older, the same and newer'
fresh; bundle "$work/home/Desktop/My Kuvo.app" 0.8.0; mkdir -p "$work/home/.kuvo-code/app"; printf %s "$work/home/Desktop/My Kuvo.app" > "$work/home/.kuvo-code/app/where"
run 0 good; opened "$work/home/Desktop/My Kuvo.app"; [[ -z "$(ls -A "$work/Applications")" ]] || fail 'a second one was installed'; step 'where it says it is'
fresh; bundle "$work/Applications/Kuvo.app" 0.7.2
run 1 stranger; said 'macOS doesn’t confirm'; said 'then run this again'; [[ ! -e "$work/opened" ]] || fail 'an app signed by someone else opened'
printf changed >> "$work/Applications/Kuvo.app/Contents/Resources/noise"
run 1 good; said 'macOS doesn’t confirm'; said 'then run this again'; [[ ! -e "$work/opened" ]] || fail 'a damaged app opened'
step 'an installed app must still have its signature and be signed by Kuvo'
fresh; bundle "$work/Applications/Kuvo.app" 1.0 com.example.other; run 1 good; said 'something else at'; [[ $(version_of "$work/Applications/Kuvo.app") == 1.0 ]] || fail 'it was changed'; step 'another app of that name stays'

fresh; mkdir "$work/image"; bundle "$work/image/Kuvo.app" 0.8.0; hdiutil create -quiet -fs HFS+ -srcfolder "$work/image" "$work/image.dmg"
disk="$work/a disk"; mkdir "$disk"; hdiutil attach -quiet -nobrowse -readonly -mountpoint "$disk" "$work/image.dmg"
mkdir -p "$work/home/.kuvo-code/app" "$work/open"; (cd "$disk" && printf %s "$(pwd -P)/Kuvo.app") > "$work/home/.kuvo-code/app/where"
printf '#!/bin/sh\n[ "$1" = -axww ] || exec /bin/ps "$@"\necho "$(cat "$HOME/.kuvo-code/app/where")/Contents/MacOS/kuvo"\n' > "$work/open/ps"; chmod +x "$work/open/ps"
TOOLS=$work/open run 1 good; said 'Quit it, then run this again'; nothing_installed
run 0 good; said 'Kuvo 9.9.9 is installed'; opened "$work/Applications/Kuvo.app"; hdiutil detach -quiet "$disk"; disk=; step 'one on its disk image isn’t installed yet'

echo 'A download that isn’t what was published installs nothing'
fresh
run 1 byte; said 'isn’t the file Kuvo published'; nothing_installed; step 'one byte changed'
run 1 cut; said 'The download was cut short'; nothing_installed; step 'cut in the middle'
run 1 gone; said 'didn’t hand out'; nothing_installed; step 'not there'
sed "s|127.0.0.1:$port|127.0.0.1:9|" "$work/install-good.sh" > "$work/install-offline.sh"; run 1 offline; said 'Check that this computer is online'; nothing_installed; step 'no network'
python3 -I - "$work/proxy" <<'PYTHON' & proxy=$!
import http.server, os, sys
class Proxy(http.server.BaseHTTPRequestHandler):
    def do_GET(self): self.send_response(407); self.send_header("Content-Length", "0"); self.end_headers()
    do_CONNECT = do_GET
    def log_message(self, *_): pass
server = http.server.HTTPServer(("127.0.0.1", 0), Proxy)
open(sys.argv[1] + ".new", "w").write(str(server.server_port)); os.replace(sys.argv[1] + ".new", sys.argv[1])
server.serve_forever()
PYTHON
for _ in {1..50}; do [[ -s "$work/proxy" ]] && break; sleep .1; done
PROXY=http://127.0.0.1:$(cat "$work/proxy") run 1 good; said 'asks for a sign-in'; nothing_installed
sed "s|http://127.0.0.1:$port|https://kuvo.invalid|" "$work/install-good.sh" > "$work/install-tunnel.sh"
PROXY=http://127.0.0.1:$(cat "$work/proxy") run 1 tunnel; said 'asks for a sign-in'; nothing_installed; kill "$proxy"; proxy=; step 'a proxy that asks for a sign-in'
run 1 altered; said 'macOS doesn’t confirm'; nothing_installed; step 'changed after it was signed'
run 1 stranger; said 'macOS doesn’t confirm'; nothing_installed; step 'signed, but not by Kuvo'

echo 'Stopped, or one at a time'
environment python3 -I -c 'import os, signal, sys; signal.signal(signal.SIGINT, signal.SIG_DFL); os.setsid(); open(sys.argv[1], "w").write(str(os.getpid())); os.execvp("sh", ["sh", "-s", "--"])' "$work/group" < "$work/install-slow.sh" > "$work/said" 2>&1 & stopping=$!
until [[ -s "$work/home/.kuvo-code-install/$zip" ]]; do kill -0 "$stopping" || fail 'it ended too soon'; sleep .05; done
busy=0; environment sh -s -- < "$work/install-good.sh" > "$work/busy" 2>&1 || busy=$?
[[ $busy == 1 ]] && grep -q 'being installed here already' "$work/busy" || fail 'a second one went on'
ended=0; kill -INT -- "-$(cat "$work/group")"; wait "$stopping" 2>/dev/null || ended=$?
[[ $ended == 130 && ! -e "$work/home/.kuvo-code-install" ]] || fail "stopped, it ended with $ended"; nothing_installed; step 'Ctrl-C leaves nothing, and a second one waits its turn'
# (As it's put in Applications, where that's a copy to another disk.)
mkdir "$work/moving"; printf '#!/bin/sh\nmkdir -p "$2/Contents"\nkill -INT "$PPID"\nsleep 1\n' > "$work/moving/mv"; chmod +x "$work/moving/mv"
fresh; TOOLS=$work/moving run 130 good; nothing_installed; step 'stopped as it’s put in Applications'
mkdir "$work/late"; printf '#!/bin/sh\ncase "$2" in */Kuvo.app) mkdir -p "$2/Contents"; echo theirs > "$2/Contents/theirs" ;; esac\nexec /bin/mv "$@"\n' > "$work/late/mv"; chmod +x "$work/late/mv"
fresh; TOOLS=$work/late run 1 good; said 'meanwhile'; [[ "$(cd "$work/Applications" && find . | sort | tr '\n' ' ')" == '. ./Kuvo.app ./Kuvo.app/Contents ./Kuvo.app/Contents/theirs ' ]] || fail 'another account’s was changed'; step 'one another account put there at that moment stays'
fresh
rm -f "$site/asked"; length=$(wc -c < "$work/install-good.sh")
for at in $(seq 1 1499 "$length") $(seq $((length - 40)) $((length - 2))); do head -c "$at" "$work/install-good.sh" | environment sh -s -- > "$work/said" 2>&1 || true; done
nothing_installed; [[ ! -e "$site/asked" ]] || fail 'cut short, the script downloaded something'; step 'a script that’s cut short runs nothing'

echo 'Where it can’t be installed'
mkdir "$work/old" "$work/intel"
printf '#!/bin/sh\necho 15.6\n' > "$work/old/sw_vers"; printf '#!/bin/sh\nexit 1\n' > "$work/intel/sysctl"; chmod +x "$work/old/sw_vers" "$work/intel/sysctl"
TOOLS=$work/old run 1 good; said 'needs macOS 26 or later, and this Mac has 15.6'
TOOLS=$work/intel run 1 good; said 'Apple silicon'
run 1 good --server; said 'is for Linux'
run 1 good --uninstall; said 'Remove Kuvo from this Mac'
nothing_installed; [[ ! -e "$site/asked" ]] || fail 'it downloaded all the same'; step 'an older macOS, an Intel Mac, and what’s for Linux alone'

if [[ -n "$real" ]]; then
    echo 'A released app'
    version=$(basename "$real"); version=${version#app-}; version=${version%-aarch64-apple-darwin.zip}
    mkdir "$site/real"; cp "$real" "$site/real/"
    script real real "$real" "$team" "$version"
    fresh; run 0 real; said "Kuvo $version is installed"; opened "$work/Applications/Kuvo.app"; step 'Apple confirms it’s Kuvo’s'
fi
echo 'All passed.'
