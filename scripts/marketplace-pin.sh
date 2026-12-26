#!/bin/sh
# Prints the key this checkout takes Marketplace lists with, for the scripts that make a release.
# While the placeholder is pinned there's none, and no release: exit 1. Nor is there without a list
# signed with it (scripts/marketplace-list.mjs), which shows that someone has its private half.
#   scripts/marketplace-pin.sh check <kuvo-box>    …and that program has it, and not the placeholder
set -eu
root=$(cd "$(dirname "$0")/.." && pwd -P)
source=$root/box/crates/kuvo_keeper/src/marketplace_key.rs
die() { printf 'marketplace-pin: %s\n' "$*" >&2; exit 1; }
pin() { sed -n "s/^pub const $1: &str = \"\([A-Za-z0-9+/]\{43\}=\)\";\$/\1/p" "$source"; }
key=$(pin MARKETPLACE_KEY)
placeholder=$(pin TEST_MARKETPLACE_KEY)
[ "${#key}" = 44 ] && [ "${#placeholder}" = 44 ] || die "the pinned key couldn't be read from $source."
[ "$key" != "$placeholder" ] ||
    die "the Marketplace list's key is still the test key: no release can be made. The owner makes the real one with scripts/make-marketplace-key.sh; pin what it prints in $source."
if [ "${1:-}" = check ]; then
    LC_ALL=C grep -aqF -- "$key" "$2" || die "$2 doesn't take Marketplace lists with the pinned key."
    if LC_ALL=C grep -aqF -- "$placeholder" "$2"; then die "$2 takes Marketplace lists signed with the test key."; fi
else
    node "$root/scripts/marketplace-list.mjs" release >/dev/null ||
        die "the pinned key hasn't signed a list to publish: no release can be made."
    printf '%s\n' "$key"
fi
