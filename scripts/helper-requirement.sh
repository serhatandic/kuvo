#!/bin/sh
# Whether a Mac that runs a public Kuvo release would let this Kuvo Helper read its Keychain items.
# The Keychain knows a program by the whole designated requirement it was signed with, not by its
# team: a Helper signed with another kind of certificate is another program to it, and every Mac that
# took it would be locked out of its own link and vault keys. Checked before a release is built and
# again on what was signed (release.sh, private-feed.sh). It reads signatures only.
#   scripts/helper-requirement.sh "<…/Kuvo Helper.app>"     a Helper that was signed
#   scripts/helper-requirement.sh --identity <identity>     what codesign would make with this
#                      identity: a small program signed with it in a temporary folder
#   HELPER_REQUIREMENT   another requirement (tests)
set -eu

# Every public Mac release's Helper has this one: Kuvo's team, with its Developer ID. Changing it
# locks out every Mac there is, unless their items were first given to the new one.
RELEASED='identifier "run.kuvo.code.box" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = C8Y523R7T5'
REQUIREMENT="${HELPER_REQUIREMENT:-$RELEASED}"

die() { printf '%s\n' "$*" >&2; exit 1; }
usage() { echo 'Usage: scripts/helper-requirement.sh "<Kuvo Helper.app>" | --identity <identity>' >&2; exit 2; }

case "${1:-}" in
    --identity)
        [ $# -eq 2 ] && [ -n "$2" ] || usage
        work=$(mktemp -d "${TMPDIR:-/tmp}/kuvo-helper-requirement.XXXXXXXX")
        trap 'rm -rf "$work"' EXIT
        trap 'exit 130' INT TERM HUP
        helper="$work/probe"
        cp /usr/bin/true "$helper"
        said=$(codesign --force --sign "$2" --timestamp=none --identifier run.kuvo.code.box "$helper" 2>&1) ||
            die "Can't sign with \"$2\": $said"
        what="A Kuvo Helper signed with \"$2\"" ;;
    "" | -*) usage ;;
    *)
        [ $# -eq 1 ] || usage
        helper=$1
        [ -e "$helper" ] || die "No Kuvo Helper at $helper."
        what="$helper" ;;
esac

if said=$(codesign --verify --strict -R="$REQUIREMENT" "$helper" 2>&1); then exit 0; fi
printf '%s\n' "$said" >&2
codesign -d -r- "$helper" 2>/dev/null | sed -n 's/^#* *designated => /  it has:  /p' >&2
printf '  needed:  %s\n' "$REQUIREMENT" >&2
die "$what isn't the Kuvo Helper that Macs already run: they couldn't read their Keychain items under it. Sign it with Kuvo's Developer ID Application certificate (SIGN_IDENTITY)."
