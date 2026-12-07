#!/bin/sh
# Installs Kuvo on Linux, for the person running it and without root:
#
#   curl -fsSL https://kuvo.run/install.sh | sh
#       the app. Run again, it updates or repairs it.
#   curl -fsSL https://kuvo.run/install.sh | sh -s -- --server
#       a computer without a screen, added to your other ones with a setup code
#   curl -fsSL https://kuvo.run/install.sh | sh -s -- --uninstall [--keep-data | --all-data]
#       removes Kuvo from this computer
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
        Linux) ;;
        Darwin) stop 'This installs Kuvo on Linux. For a Mac, download it from https://kuvo.run/download.' ;;
        *) stop 'This installs Kuvo on Linux. Kuvo for other systems is at https://kuvo.run/download.' ;;
    esac
    case "$(uname -m)" in
        x86_64 | amd64) processor=x86_64 sum='@SUM_X86_64@' bytes='@BYTES_X86_64@' unpacked='@UNPACKED_X86_64@' ;;
        aarch64 | arm64) processor=aarch64 sum='@SUM_AARCH64@' bytes='@BYTES_AARCH64@' unpacked='@UNPACKED_AARCH64@' ;;
        *) stop "Kuvo doesn’t run on this processor ($(uname -m)). It needs a 64-bit Intel, AMD or ARM one." ;;
    esac
    [ -n "${HOME:-}" ] && [ -d "$HOME" ] && [ -w "$HOME" ] || stop 'Your home folder wasn’t found, or can’t be written to. Kuvo is installed there.'
    if [ "$(id -u)" = 0 ]; then
        # (A server whose only account is root is fine: it has no sudo behind it.)
        [ -z "${SUDO_USER:-}" ] || [ "$SUDO_USER" = root ] || stop "Kuvo is installed for one person. Run this as $SUDO_USER, without sudo."
        [ "$doing" != app ] || stop 'Kuvo’s app is installed for one person, not for root. Run this as yourself.'
    fi
    if [ "$doing" = app ]; then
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

    work=$HOME/.kuvo-code-install
    # A process's number and when it started: a number alone may be another's by now.
    when() { cut -d ' ' -f 22 "/proc/$1/stat" 2>/dev/null || :; }
    # One install at a time, in a folder of its own that's gone when it ends. One whose owner was
    # killed is cleared away.
    take_folder() {
        tries=0
        until mkdir -m 700 "$work" 2>/dev/null; do
            [ -d "$work" ] && [ ! -L "$work" ] || stop "Kuvo couldn’t make the folder $work."
            tries=$((tries + 1))
            owner='' started=''
            [ ! -f "$work/owner" ] || read -r owner started <"$work/owner" || :
            case "$owner" in
                '' | *[!0-9]*) [ "$tries" -gt 2 ] || { sleep 1; continue; } ;;
                *) [ -z "$started" ] || [ "$(when "$owner")" != "$started" ] || stop 'Kuvo is being installed here already. Wait until that’s done, then run this again.' ;;
            esac
            [ "$tries" -lt 9 ] || stop "Kuvo couldn’t clear the folder $work. Delete it, then run this again."
            ! mv "$work" "$work.$$" 2>/dev/null || rm -rf -- "$work.$$"
        done
        trap 'rm -rf -- "$work"' EXIT
        trap 'exit 130' HUP INT TERM
        printf '%s %s\n' "$$" "$(when "$$")" >"$work/owner" || no_space
    }
    no_space() { stop "There isn’t enough space for Kuvo in your home folder. Free some up, then run this again. Nothing was installed."; }
    # The kilobytes free where the download goes.
    free_here() { LC_ALL=C df -Pk "$work" | sed -n '2s/.*[[:space:]]\([0-9][0-9]*\)[[:space:]][[:space:]]*[0-9-]*%*[[:space:]].*/\1/p'; }
    megabytes() { echo $((($1 + 999999) / 1000000)); }
    sum_of() {
        if has sha256sum; then sha256sum
        elif has shasum; then shasum -a 256
        else openssl dgst -sha256 -r
        fi <"$1" | cut -c 1-64
    }
    unreachable() { stop "Kuvo couldn’t be downloaded. Check that this computer is online and reaches $(printf '%s' "$from" | cut -d / -f 3), then run this again. Nothing was installed."; }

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
        # (The download, what's in it, and that again where it's installed; and room for Kuvo to set
        # itself up.)
        needed=$((bytes + 2 * unpacked + 300000000))
        free=$(free_here)
        case "$free" in
            '' | *[!0-9]*) ;;
            *) [ $((free / 1000 * 1024)) -ge $((needed / 1000)) ] || stop "Kuvo needs $(megabytes "$needed") MB free in your home folder, and there’s $((free * 1024 / 1000000)) MB. Free some up, then run this again. Nothing was installed." ;;
        esac
        file=Kuvo-linux-$processor.tar.gz
        say "Downloading Kuvo $version ($(megabytes "$bytes") MB)…"
        got=0
        if has curl; then
            case "$from" in https:*) only='=https' ;; *) only='=http' ;; esac
            if [ -t 2 ]; then shown=--progress-bar; else shown=-sS; fi
            curl -fL "$shown" --proto "$only" --retry 2 --connect-timeout 20 --speed-limit 1 --speed-time 60 -o "$work/$file" "$from/$file" </dev/null || got=$?
        else
            wget -q -T 60 -t 3 -O "$work/$file" "$from/$file" </dev/null || got=$?
        fi
        there=0
        [ ! -f "$work/$file" ] || there=$(wc -c <"$work/$file" | tr -d ' ')
        if [ "$got" != 0 ] || [ "$there" != "$bytes" ]; then
            case "$(free_here)" in [0-9] | [0-9][0-9] | [0-9][0-9][0-9]) no_space ;; esac
            [ "$there" = 0 ] || [ "$there" -gt "$bytes" ] || stop 'The download was cut short, so it was thrown away. Run this again. Nothing was installed.'
            [ "$there" -gt "$bytes" ] || unreachable
        fi
        [ "$(sum_of "$work/$file")" = "$sum" ] || stop 'The download isn’t the file Kuvo published, so it was thrown away. Nothing was installed. Run this again; if it happens again, please tell us: https://github.com/serhatandic/kuvo/issues'
        tar -xzof "$work/$file" -C "$work" "$@" </dev/null 2>"$work/said" || no_space
        rm -f -- "$work/$file"
        program=$work/kuvo/box-release/kuvo-install-bin
        [ "$("$program" selftest </dev/null 2>/dev/null)" = ok ] || stop "Programs can’t be run from your home folder ($HOME) on this computer, and Kuvo is installed there. Nothing was installed."
    }

    case "$doing" in
        app)
            download kuvo
            "$program" install-app "$work/kuvo" $older </dev/null || exit $?
            ;;
        server) kuvo_server ;;
        uninstall) kuvo_uninstall ;;
    esac
}

# What the box's installer answered for $1, in its last line's JSON.
kuvo_said() { printf '%s\n' "$answer" | sed -n 's/.*"'"$1"'":"\(\([^"\\]\|\\.\)*\)".*/\1/p' | sed 's/\\\(.\)/\1/g'; }

# A computer without a screen: only Kuvo's own part, joined to the person's other computers.
kuvo_server() {
    download kuvo/box-release
    installer=$work/kuvo/box-release/kuvo-install
    answer=$(sh "$installer" status </dev/null | tail -n 1) || :
    case "$(kuvo_said verdict)" in
        machine)
            say 'Kuvo is set up here already. Checking it…'
            answer=$(sh "$installer" again </dev/null | tail -n 1) || :
            [ "$(kuvo_said result)" = done ] || stop "$(kuvo_said message)"
            say "Kuvo $(kuvo_said version) is running on this server. It updates itself along with your other computers, and is looking for an update now."
            kuvo_note
            return
            ;;
        fresh) ;;
        *)
            message=$(kuvo_said message)
            stop "${message:-Kuvo couldn’t tell what’s on this computer. Nothing was installed.}"
            ;;
    esac
    # (The code is typed, never an argument or a variable, which other people on this computer can see.
    # The script itself comes in on standard input.)
    { true </dev/tty; } 2>/dev/null || stop 'There’s no terminal here to type the setup code in. Run this in one; over SSH, with ssh -t.'
    say 'In Kuvo on another of your computers, choose Add a Computer for a setup code.'
    tries=0
    while :; do
        printf 'Setup code: ' >/dev/tty
        code=''
        IFS= read -r code </dev/tty || :
        [ -n "$code" ] || stop 'No code was typed, so nothing was installed.'
        say 'Adding this server to your computers…'
        answer=$(printf '%s\n' "$code" | sh "$installer" join 2>"$work/said" | tail -n 1) || :
        code=''
        [ "$(kuvo_said result)" != done ] || break
        message=$(kuvo_said message)
        say "${message:-This server couldn’t be added.}" >&2
        tries=$((tries + 1))
        [ "$(kuvo_said result)" = refused ] && [ "$tries" -lt 3 ] || exit 1
    done
    say "Kuvo $version is running on this server, and it’s one of your computers now: $(uname -n)."
    aside=$(kuvo_said setAside)
    [ -z "$aside" ] || say "  What an earlier Kuvo kept here is in $aside."
    say '  It goes on after you sign out.'
    say "  Remove it with: $script -s -- --uninstall"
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
    if [ ! -d "$app" ] && [ ! -d "$HOME/.kuvo-code" ] && [ ! -d "$HOME/.kuvo-code-removal-receipts" ]; then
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
