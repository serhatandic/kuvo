#!/bin/sh
# Installs Kuvo on Linux or a Mac, for the person running it and without root:
#
#   curl -fsSL https://kuvo.run/install.sh | sh
#       the app. Run again on Linux, it updates or repairs it. On a Mac, a Kuvo that's there is only
#       opened: it updates itself.
#   curl -fsSL https://kuvo.run/install.sh | sh -s -- --server
#       a computer without a screen, added to your other ones with a setup code
#   curl -fsSL https://kuvo.run/install.sh | sh -s -- --uninstall [--keep-data | --all-data]
#       removes Kuvo from this computer
#   (The last two are for Linux.)
#
# Each release publishes its own copy of this script, with its version and its files' SHA-256 written
# in it (scripts/linux-installer.py), so a file that isn't the one published is never opened. What
# it installs and where: docs/architecture/linux-app.md.
#
# All of it is one function, called on the last line: a download of this script that's cut short runs
# nothing.
kuvo_install() {
    set -eu
    version='@VERSION@'
    from='@FROM@'
    script='curl -fsSL https://kuvo.run/install.sh | sh'

    say() { printf '%s\n' "$*"; }
    stop() {
        printf '%s\n' "$*" >&2
        exit 1
    }
    usage() {
        say "Usage: $script
       $script -s -- --server
       $script -s -- --uninstall [--keep-data | --all-data]" >&2
        exit 2
    }
    has() { command -v "$1" >/dev/null 2>&1; }

    nothing='Nothing was installed.'
    doing=app older='' choice=''
    for word in "$@"; do
        case "$word" in
            --server) [ "$doing" = app ] || usage; doing=server ;;
            --uninstall) [ "$doing" = app ] || usage; doing=uninstall ;;
            --older) older=--older ;;
            --keep-data | --all-data) [ -z "$choice" ] || usage; choice=$word ;;
            *) usage ;;
        esac
    done
    [ -z "$choice" ] || [ "$doing" = uninstall ] || usage
    [ -z "$older" ] || [ "$doing" = app ] || usage

    case "$(uname -s)" in
        Linux) system=linux ;;
        Darwin) system=mac ;;
        *) stop 'This installs Kuvo on Linux and the Mac. Kuvo for other systems is at https://kuvo.run/download.' ;;
    esac
    [ "$system" = linux ] || kuvo_mac_fits
    [ "$system" = mac ] || case "$(uname -m)" in
        x86_64 | amd64) processor=x86_64 sum='@SUM_X86_64@' bytes='@BYTES_X86_64@' unpacked='@UNPACKED_X86_64@' server='@SERVER_X86_64@' ;;
        aarch64 | arm64) processor=aarch64 sum='@SUM_AARCH64@' bytes='@BYTES_AARCH64@' unpacked='@UNPACKED_AARCH64@' server='@SERVER_AARCH64@' ;;
        *) stop "Kuvo doesn’t run on this processor ($(uname -m)). It needs a 64-bit Intel, AMD or ARM one." ;;
    esac
    [ -n "${HOME:-}" ] && [ -d "$HOME" ] && [ -w "$HOME" ] || stop 'Your home folder wasn’t found, or can’t be written to. Kuvo is installed there.'
    if [ "$(id -u)" = 0 ]; then
        # (A server whose only account is root is fine: it has no sudo behind it.)
        [ -z "${SUDO_USER:-}" ] || [ "$SUDO_USER" = root ] || stop "Kuvo is installed for one person. Run this as $SUDO_USER, without sudo."
        [ "$doing" != app ] || stop 'Kuvo’s app is installed for one person, not for root. Run this as yourself.'
    fi
    if [ "$system-$doing" = linux-app ]; then
        case "$(uname -r)" in
            *[Mm]icrosoft* | *WSL*)
                [ -n "${KUVO_TEST_WSL_DESKTOP:-}" ] ||
                    stop 'Kuvo’s app doesn’t run inside WSL. Install Kuvo on Windows (https://kuvo.run/download), then add WSL from there.'
                ;;
        esac
        if [ -z "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ] && [ ! -d /usr/share/xsessions ] && [ ! -d /usr/share/wayland-sessions ]; then
            stop "This computer has no desktop for Kuvo’s app. To add it to your other computers as a server, run:
  $script -s -- --server"
        fi
    fi

    [ "$doing" != uninstall ] || nothing='Nothing was removed.'

    work=$HOME/.kuvo-code-install
    # A process's number and when it started: a number alone may be another's by now.
    when() {
        case "$system" in
            linux) cut -d ' ' -f 22 "/proc/$1/stat" 2>/dev/null || : ;;
            mac) LC_ALL=C ps -o lstart= -p "$1" 2>/dev/null | tr -s ' ' _ || : ;;
        esac
    }
    # Whether the folder $1 is a running install's.
    owned() {
        owner='' started=''
        [ ! -f "$1/owner" ] || read -r owner started <"$1/owner" || :
        case "$owner" in '' | *[!0-9]*) return 1 ;; esac
        [ -n "$started" ] && [ "$(when "$owner")" = "$started" ]
    }
    busy() { stop "Kuvo is being installed here already. Wait until that’s done, then run this again."; }
    # One install at a time, in a folder of its own that's gone when it ends. One whose owner was
    # killed is cleared away.
    take_folder() {
        tries=0
        until mkdir -m 700 "$work" 2>/dev/null; do
            [ -d "$work" ] && [ ! -L "$work" ] || stop "Kuvo couldn’t make the folder $work."
            tries=$((tries + 1))
            ! owned "$work" || busy
            # (One that was just made has no owner yet.)
            [ -n "$owner" ] || [ "$tries" -gt 2 ] || { sleep 1; continue; }
            [ "$tries" -lt 9 ] || stop "Kuvo couldn’t clear the folder $work. Delete it, then run this again."
            mv "$work" "$work.$$" 2>/dev/null || continue
            # (Another that cleared it first may have made its own there meanwhile: it gets that back.)
            if owned "$work.$$"; then
                [ -e "$work" ] || mv "$work.$$" "$work"
                busy
            fi
            rm -rf -- "$work.$$"
        done
        trap 'rm -rf -- "$work"' EXIT
        trap 'exit 130' HUP INT TERM
        printf '%s %s\n' "$$" "$(when "$$")" >"$work/owner" || no_space
    }
    no_space() { stop "There isn’t enough space for Kuvo in your home folder. Free some up, then run this again. $nothing"; }
    # The kilobytes free where the download goes.
    free_here() { LC_ALL=C df -Pk "$work" | sed -n '2s/.*[[:space:]]\([0-9][0-9]*\)[[:space:]][[:space:]]*[0-9-]*%*[[:space:]].*/\1/p'; }
    megabytes() { echo $((($1 + 999999) / 1000000)); }
    sum_of() {
        if has sha256sum; then sha256sum
        elif has shasum; then shasum -a 256
        else openssl dgst -sha256 -r
        fi <"$1" | cut -c 1-64
    }
    unreachable() { stop "Kuvo couldn’t be downloaded. Check that this computer is online and reaches $(printf '%s' "$from" | cut -d / -f 3), then run this again. $nothing"; }

    # Downloads this release's file, checks it, and unpacks what's named out of it into $work/kuvo.
    # Nothing in it is opened before its SHA-256 is the one written above.
    download() {
        for tool in tar gzip cut df sed; do
            has "$tool" || stop "This needs “$tool”, which isn’t on this computer. Add it with your system’s software manager, then run this again."
        done
        has sha256sum || has shasum || has openssl || stop 'This needs “sha256sum”, which isn’t on this computer. Add it with your system’s software manager, then run this again.'
        has curl || has wget || stop 'This needs curl or wget, and neither is on this computer. Add one with your system’s software manager, then run this again.'
        [ -n "$sum" ] || stop "Kuvo $version isn’t published for this processor ($processor)."
        take_folder
        # (The download and what's taken out of it; that again where it's installed, with room for
        # Kuvo to set itself up.)
        case "$doing" in
            app) needed=$((bytes + 2 * unpacked + 300000000)) ;;
            server) needed=$((bytes + 2 * server + 300000000)) ;;
            *) needed=$((bytes + server)) ;;
        esac
        [ "$doing" != server ] || [ ! -e "$HOME/.kuvo-code/bin" ] || needed=$((bytes + server))
        free=$(free_here)
        case "$free" in
            '' | *[!0-9]*) ;;
            *) [ $((free / 1000 * 1024)) -ge $((needed / 1000)) ] || stop "Kuvo needs $(megabytes "$needed") MB free in your home folder, and there’s $((free * 1024 / 1000000)) MB. Free some up, then run this again. $nothing" ;;
        esac
        case "$system" in
            linux) file=Kuvo-linux-$processor.tar.gz ;;
            mac) file=app-$version-$processor-apple-darwin.zip ;;
        esac
        say "Downloading Kuvo $version ($(megabytes "$bytes") MB)…"
        got=0 answers=''
        if has curl; then
            case "$from" in https:*) only='=https' ;; *) only='=http' ;; esac
            if [ -t 2 ]; then shown=--progress-bar; else shown=-sS; fi
            fetch() { curl -fL "$shown" --proto "$only" --connect-timeout 20 --speed-limit 1 --speed-time 60 "$@" "$from/$file" </dev/null; }
            case "$(command -v curl)" in
                # (Ubuntu's snap of it can't write into a hidden folder, only into a pipe.)
                */snap/*)
                    { fetch || echo $? >"$work/got"; } | cat >"$work/$file" || got=23
                    [ ! -f "$work/got" ] || read -r got <"$work/got"
                    ;;
                *) answers=$(fetch --retry 2 -o "$work/$file" -w '%{http_connect} %{http_code}') || got=$? ;;
            esac
        else
            wget -q -T 60 -t 3 -O "$work/$file" "$from/$file" </dev/null || got=$?
            # (Said as curl says it: the server answered with an error.)
            [ "$got" != 8 ] || got=22
        fi
        there=0
        [ ! -f "$work/$file" ] || there=$(wc -c <"$work/$file" | tr -d ' ')
        if [ "$got" != 0 ] || [ "$there" != "$bytes" ]; then
            case "$(free_here)" in [0-9] | [0-9][0-9] | [0-9][0-9][0-9]) no_space ;; esac
            case "$answers" in *407*) stop "Your network asks for a sign-in before it lets this through (its proxy does). Sign in there, then run this again. $nothing" ;; esac
            case "$got" in
                22) stop "$(printf '%s' "$from" | cut -d / -f 3) answered, but didn’t hand out Kuvo’s download. Run this again in a while. $nothing" ;;
                23) stop "Kuvo’s download couldn’t be written into $work. $nothing" ;;
            esac
            [ "$there" = 0 ] || [ "$there" -gt "$bytes" ] || stop "The download was cut short, so it was thrown away. Run this again. $nothing"
            [ "$there" -gt "$bytes" ] || unreachable
        fi
        [ "$(sum_of "$work/$file")" = "$sum" ] || stop "The download isn’t the file Kuvo published, so it was thrown away. $nothing Run this again; if it happens again, please tell us: https://github.com/serhatandic/kuvo/issues"
        case "$system" in
            linux) unpack() { tar -xzof "$work/$file" -C "$work" "$@"; } ;;
            mac) unpack() { ditto -x -k "$work/$file" "$work"; } ;;
        esac
        if ! unpack "$@" </dev/null 2>"$work/said"; then
            case "$(free_here)" in [0-9] | [0-9][0-9] | [0-9][0-9][0-9] | [0-9][0-9][0-9][0-9]) no_space ;; esac
            stop "Kuvo’s download couldn’t be unpacked: $(tail -n 1 "$work/said"). $nothing"
        fi
        rm -f -- "$work/$file"
        [ "$system" = linux ] || return 0
        program=$work/kuvo/box-release/kuvo-install-bin
        [ "$("$program" selftest </dev/null 2>/dev/null)" = ok ] || stop "Programs can’t be run from your home folder ($HOME) on this computer, and Kuvo needs that. $nothing"
    }

    case "$doing" in
        app)
            [ "$system" = linux ] || { kuvo_mac; return; }
            download kuvo
            "$program" install-app "$work/kuvo" $older </dev/null || exit $?
            ;;
        server) kuvo_server ;;
        uninstall) kuvo_uninstall ;;
    esac
}

# Whether Kuvo runs on this Mac, and what's downloaded for it.
kuvo_mac_fits() {
    case "$doing" in
        server) stop 'Adding a server with this is for Linux. On a Mac, install the app: run this without --server.' ;;
        uninstall) stop 'To remove Kuvo from this Mac, open Settings in Kuvo and pick this Mac. “Remove Kuvo from this Mac” is at the foot of its page.' ;;
    esac
    # (Asked of the Mac itself: a terminal that runs as an Intel one is told x86_64.)
    [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] || stop 'Kuvo needs a Mac with Apple silicon (M1 or later).'
    processor=aarch64 sum='@SUM_MAC@' bytes='@BYTES_MAC@' unpacked='@UNPACKED_MAC@' needs='@NEEDS_MAC@' team='@TEAM_MAC@'
    here=$(sw_vers -productVersion)
    [ "${here%%.*}" -ge "${needs%%.*}" ] || stop "Kuvo needs macOS ${needs%.0} or later, and this Mac has $here. Update macOS, then run this again."
}

# Whether the app at $1 is only passing: on a disk that can't be written to, or moved there by macOS.
kuvo_mac_passing() {
    case "$1" in */AppTranslocation/*) return 0 ;; esac
    disk=$(df -P "$1" | sed -n '2s/.*% *\(\/.*\)$/\1/p')
    [ -n "$disk" ] && mount | grep -F " on $disk (" | grep -q '[(,] *read-only[,)]'
}

# Check the same signature on an installed copy and on a new download.
kuvo_mac_signed() {
    codesign --verify --deep --strict "$1" 2>/dev/null || return 1
    [ -z "$team" ] || codesign --verify -R="anchor apple generic and certificate leaf[subject.OU] = \"$team\" and identifier \"run.kuvo.code\"" "$1" 2>/dev/null
}

# The app on a Mac: downloaded, checked with Apple's own tools, and put in Applications. A Kuvo that's
# there is never touched, whatever its version: it updates itself, and may be at work.
kuvo_mac() {
    apps=/Applications
    noted=''
    [ ! -f "$HOME/.kuvo-code/app/where" ] || read -r noted <"$HOME/.kuvo-code/app/where" || :
    for there in "$noted" "$apps/Kuvo.app" "$HOME/Applications/Kuvo.app" "$apps/Kuvo Code.app" "$HOME/Applications/Kuvo Code.app"; do
        [ -n "$there" ] && [ -e "$there" ] || continue
        # (One opened from its disk image, or where macOS keeps it apart, isn't installed, and can't update itself.)
        if [ "$there" = "$noted" ] && kuvo_mac_passing "$there"; then
            ! ps -axww -o comm= | grep -qF "$there/" || stop "Kuvo is open from its disk image or a download, and isn’t installed yet. Quit it, then run this again. $nothing"
            continue
        fi
        [ "$(plutil -extract CFBundleIdentifier raw -o - "$there/Contents/Info.plist" 2>/dev/null)" = run.kuvo.code ] ||
            stop "There’s something else at $there, so nothing was installed. Move it or rename it, then run this again."
        kuvo_mac_signed "$there" || stop "macOS doesn’t confirm that $there is Kuvo’s app. It wasn’t opened or changed. Move it out of Applications or rename it, then run this again. Your sessions and settings stay."
        say "Kuvo $(plutil -extract CFBundleShortVersionString raw -o - "$there/Contents/Info.plist") is on this Mac already, in ${there%/*}. It updates itself, so nothing was changed. Opening it…"
        open "$there" || stop "It couldn’t be opened. Move it to the Trash, then run this again: your sessions and settings stay."
        return
    done
    if [ ! -w "$apps" ]; then
        # (An account that isn't an administrator's has an Applications folder of its own.)
        apps=$HOME/Applications
        [ ! -e "$apps" ] || [ -w "$apps" ] || stop "Kuvo couldn’t be put in $apps, as this account can’t write there. $nothing"
    fi
    download
    app=$work/Kuvo.app
    refused="macOS doesn’t confirm that the download is Kuvo’s app, so it was thrown away. $nothing Run this again; if it happens again, please tell us: https://github.com/serhatandic/kuvo/issues"
    kuvo_mac_signed "$app" || stop "$refused"
    # (Kuvo's own Developer ID, and Apple's word that it checked the app. A test's app has neither.)
    if [ -n "$team" ]; then
        spctl --assess --type execute "$app" 2>/dev/null || stop "$refused"
    fi
    # Beside its place first, as that's a copy where Applications is on another disk: what's stopped in
    # the middle never has the app's name, and goes.
    mkdir -p "$apps" || stop "Kuvo couldn’t make the folder $apps. $nothing"
    for left in "$apps"/.Kuvo.app.installing-*; do
        [ ! -O "$left" ] || rm -rf -- "$left"
    done
    placing=$apps/.Kuvo.app.installing-$$
    trap 'rm -rf -- "$work" "$placing"' EXIT
    mv "$app" "$placing" || stop "Kuvo couldn’t be put in $apps. $nothing"
    meanwhile="Kuvo was put in $apps meanwhile, so this left it as it is."
    [ ! -e "$apps/Kuvo.app" ] || stop "$meanwhile"
    mv "$placing" "$apps/Kuvo.app" || stop "Kuvo couldn’t be put in $apps. $nothing"
    # (One that came there in that very moment: mv put this one inside it.)
    if [ -e "$apps/Kuvo.app/${placing##*/}" ]; then
        rm -rf -- "$apps/Kuvo.app/${placing##*/}"
        stop "$meanwhile"
    fi
    say "Kuvo $version is installed in $apps. Opening it…"
    open "$apps/Kuvo.app" || stop "It couldn’t be opened by itself. Open Kuvo from $apps."
}

# What the box's installer answered for $1, in its last line's JSON.
kuvo_said() { printf '%s\n' "$answer" | sed -n 's/.*"'"$1"'":"\(\([^"\\]\|\\.\)*\)".*/\1/p' | sed 's/\\\(.\)/\1/g'; }

# A computer without a screen: only Kuvo's own part, joined to the person's other computers.
kuvo_server() {
    download kuvo/box-release
    installer=$work/kuvo/box-release/kuvo-install
    answer=$(sh "$installer" status </dev/null | tail -n 1) || :
    if [ "$(kuvo_said result)" = refused ] && [ -n "$(kuvo_said url)" ]; then
        stop "$(kuvo_said message)
Run the downloaded script with sh install.sh --server."
    fi
    kept=$(kuvo_said kept)
    case "$(kuvo_said verdict)-$kept" in
        # (Or it was being removed, and that stopped before it left your other computers.)
        machine-* | fresh-member)
            kuvo_again
            return
            ;;
        fresh-*) ;;
        *)
            message=$(kuvo_said message)
            stop "${message:-Kuvo couldn’t tell what’s on this computer. Nothing was installed.}"
            ;;
    esac
    # (The code is typed, never an argument or a variable, which other people on this computer can see.
    # The script itself comes in on standard input.)
    { true </dev/tty; } 2>/dev/null || stop 'There’s no terminal here to type the setup code in. Run this in one; over SSH, with ssh -t.'
    if [ "$kept" = joining ]; then
        say 'This server was being added to your computers, and that wasn’t finished. Enter a new setup code or press Enter to continue without joining.'
    else
        [ -z "$kept" ] || say 'Kuvo was removed here and its data kept. It goes on with that: its sessions, bots and settings.'
    fi
    say 'Open Add a Computer in Kuvo on your other computer. Keep it open to approve this request.'
    say 'Only enter a code you made yourself. Someone else’s code gives them access to this computer.'
    tries=0
    while :; do
        printf 'Setup code: ' >/dev/tty
        code=''
        IFS= read -r code </dev/tty || :
        if [ -z "$code" ]; then
            [ "$kept" = joining ] || stop 'No code was typed, so nothing was installed.'
            kuvo_again
            return
        fi
        say 'Adding this server to your computers…'
        answer=$(printf '%s\n' "$code" | sh "$installer" join 2>/dev/tty | tail -n 1) || :
        code=''
        [ "$(kuvo_said result)" != done ] || break
        message=$(kuvo_said message)
        say "${message:-This server couldn’t be added.}" >&2
        tries=$((tries + 1))
        [ "$(kuvo_said result)" = refused ] && [ "$tries" -lt 3 ] || exit 1
    done
    [ -z "$kept" ] || version=$(kuvo_said version)
    say "Kuvo $version is running on this server, and it’s one of your computers now: $(uname -n)."
    aside=$(kuvo_said setAside)
    [ -z "$aside" ] || say "  What an earlier Kuvo kept here is in $aside."
    say '  It keeps running after you sign out.'
    say "  Remove it with: $script -s -- --uninstall"
    kuvo_note
}

# Kuvo that's set up here already: put right, and started where it isn't running.
kuvo_again() {
    say 'Kuvo is set up here already. Checking it…'
    answer=$(sh "$installer" again </dev/null | tail -n 1) || :
    [ "$(kuvo_said result)" = done ] || stop "$(kuvo_said message)"
    say "Kuvo $(kuvo_said version) is running on this server. It updates itself along with your other computers, and is looking for an update now."
    kuvo_note
}

# What's the person's to do, where the box says there's something.
kuvo_note() {
    note=$(kuvo_said note)
    [ -n "$note" ] || return 0
    say ''
    say "$note"
    command=$(kuvo_said command)
    [ -z "$command" ] || say "  $command"
}

# Removing Kuvo is the box's: the program that's installed here does it, or one downloaded for it.
kuvo_uninstall() {
    app=$HOME/.local/share/kuvo
    if [ ! -d "$app" ] && [ ! -d "$app.removed" ] && [ ! -d "$HOME/.kuvo-code" ] && [ ! -d "$HOME/.kuvo-code-removal-receipts" ]; then
        say 'Kuvo isn’t installed here.'
        return
    fi
    current=''
    [ ! -f "$app/current" ] || read -r current <"$app/current" || :
    for program in "$app/versions/$current/box-release/kuvo-install-bin" "$HOME/.kuvo-code/bin/kuvo-box" ''; do
        # (One that doesn’t know how says so with another number.)
        knows=0
        [ -z "$program" ] || [ ! -x "$program" ] || "$program" uninstall-linux --known </dev/null >/dev/null 2>&1 || knows=$?
        [ "$knows" != 2 ] || break
    done
    [ -n "$program" ] || download kuvo/box-release
    "$program" uninstall-linux $choice </dev/null || exit $?
}

{ kuvo_install "$@"; }
