#!/bin/bash
# Makes the key the Marketplace list is signed with. For its owner, once, in Terminal on the Mac they
# sit at, with Kuvo and its Vault there. It needs no checkout:
#
#   bash <(curl -fsSL https://raw.githubusercontent.com/serhatandic/kuvo/<commit>/scripts/make-marketplace-key.sh)
#
# It says how to fill in the Vault's item, an API key named KUVO_MARKETPLACE_KEY, and waits for Return.
# Then the private half goes on the clipboard, marked so clipboard histories leave it out and other
# devices don't get it. Paste it there, save, and press Return again: the clipboard is cleared, and only
# the public half is printed (not if anything else was copied meanwhile). The private half is never
# shown, nor in a file or on a command line. (Kuvo has no command that adds to the Vault, so
# nothing that runs on this Mac can: the clipboard is the way in.)
#
# Node.js makes the key, or an OpenSSL that knows Ed25519 (the one that comes with macOS doesn't): the
# same bytes either way.
#
# Then pin the public half: MARKETPLACE_KEY in box/crates/kuvo_keeper/src/marketplace_key.rs. The pin
# counts only once `node scripts/marketplace-list.mjs check-key` passed through vault_run. Where that
# file is next to this script and has a real key, no other is made.
set -euo pipefail
{ set +x; } 2>/dev/null
unset HISTFILE
say() { printf '%s\n' "$*"; }
die() { printf '%s\n' "$*" >&2; exit 1; }

# ---- The key, in memory: `private` (PKCS #8, base64, one line) and `public` ----

private='' public='' maker='' openssl=''

with_node() {
    node -e '
const { privateKey, publicKey } = require("crypto").generateKeyPairSync("ed25519");
const der = (key, type) => key.export({ type, format: "der" });
process.stdout.write(der(privateKey, "pkcs8").toString("base64") + " " + der(publicKey, "spki").slice(-32).toString("base64"));'
}
with_openssl() {
    local made
    made=$("$openssl" genpkey -algorithm ED25519 -outform DER | "$openssl" base64 -A)
    printf '%s ' "$made"
    printf '%s' "$made" | "$openssl" base64 -d -A | "$openssl" pkey -inform DER -pubout -outform DER | tail -c 32 | "$openssl" base64 -A
}
# Whether `with` makes keys here, whole and in the one form both have. (Tried on one that's thrown away.)
makes_keys() {
    local pair
    pair=$("$1" 2>/dev/null) || return 1
    private=${pair%% *} public=${pair#* }
    local whole='^MC4CAQAwBQYDK2VwBCIEI[A-Za-z0-9+/]{43}$' half='^[A-Za-z0-9+/]{43}=$'
    [[ "$private" =~ $whole && "$public" =~ $half ]]
}
find_maker() {
    if makes_keys with_node; then maker=with_node; return; fi
    while IFS= read -r openssl; do
        if makes_keys with_openssl; then maker=with_openssl; return; fi
    done < <(type -ap openssl; say "${HOMEBREW_PREFIX:-/opt/homebrew}/opt/openssl@3/bin/openssl")
    die "This Mac has neither Node.js nor an OpenSSL that can make this key. Install Node.js (nodejs.org), then run this again. Nothing was made."
}

# ---- The clipboard, for this Mac only. What's put there comes on stdin, never as an argument. ----

clipboard() {
    osascript -l JavaScript -e '
ObjC.import("AppKit");
const read = () => $.NSString.alloc.initWithDataEncoding($.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile, $.NSUTF8StringEncoding);
function run([what]) {
  const board = $.NSPasteboard.generalPasteboard, text = $.NSPasteboardTypeString, given = read();
  if (what !== "put") {
    const now = board.stringForType(text), held = !now.isNil() && now.isEqualToString(given);
    if (held && what === "clear") board.clearContents;
    return held ? "ok" : "";
  }
  board.prepareForNewContentsWithOptions($.NSPasteboardContentsCurrentHostOnly);
  for (const mark of ["org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType"]) board.setStringForType($(""), $(mark));
  return board.setStringForType(given, text) ? "ok" : "";
}' "$1"
}

# ---- The terminal ----

# Throws away what was typed ahead, until half a second goes by without any: a Return pressed twice,
# or held, answers one question.
nothing_typed() {
    stty -icanon -echo min 0 time 5
    while [[ -n "$(dd bs=256 count=1 2>/dev/null | od -An -tx1)" ]]; do :; done
    stty "$terminal"
}
on_clipboard=
finish() {
    if [[ -n "$on_clipboard" ]]; then
        printf '%s' "$private" | clipboard clear >/dev/null 2>&1 || say "Clear the clipboard yourself: copy anything else." >&2
        on_clipboard=
    fi
    stty "$terminal" 2>/dev/null || true
}
stopped() {
    if [[ -n "$on_clipboard" ]]; then die "Stopped. If you saved the item, delete it in the Vault. Then run this again."; fi
    die "Stopped. Nothing was made."
}

# (All in one function, called on the last line: a download cut short runs nothing.)
main() {
    [[ "$(uname -s)" == Darwin ]] || die "Run this on a Mac."
    [[ -t 0 && -t 1 ]] || die "Run this yourself, in Terminal: it waits for you, and nothing else should read what it says."
    local pin
    pin="$(dirname "${BASH_SOURCE[0]}")/../box/crates/kuvo_keeper/src/marketplace_key.rs"
    if [[ -f "$pin" ]]; then
        pinned() { sed -n "s/^pub const $1: &str = \"\(.*\)\";\$/\1/p" "$pin"; }
        [[ "$(pinned MARKETPLACE_KEY)" == "$(pinned TEST_MARKETPLACE_KEY)" ]] ||
            die "The Marketplace key is made and pinned already, so this makes no other. Nothing was changed."
    fi
    find_maker

    terminal=$(stty -g)
    trap finish EXIT
    trap stopped INT TERM HUP
    nothing_typed
    say "This makes the Marketplace key, once. If you've already handed over a public half, press Ctrl-C:"
    say "don't run this again, and don't delete KUVO_MARKETPLACE_KEY in the Vault. Its other half is there."
    say ""
    # (All there is to type or copy, the item's name too, comes before the key is on the clipboard:
    # copying anything after that would take its place.)
    say "In Kuvo, open Settings > Vault > Add… > API Key, and fill in all but the key:"
    say "  Name:              KUVO_MARKETPLACE_KEY"
    say "  Who can use it:    Only Some: Kuvo Foreman"
    say "Then press Return here: the private half goes on the clipboard."
    read -r -s -t 600 || stopped

    makes_keys "$maker" || die "The key couldn't be made."
    on_clipboard=1
    [[ "$(printf '%s' "$private" | clipboard put)" == ok ]] || die "The clipboard couldn't be used. Nothing was kept."
    nothing_typed
    say ""
    say "It's there. Paste it as the item's key and save the item, copying nothing else before that."
    say "Then press Return here. (The clipboard is cleared then, or after 10 minutes.)"
    read -r -s -t 600 || stopped
    [[ "$(printf '%s' "$private" | clipboard held)" == ok ]] ||
        die "Something else was copied meanwhile, so the Vault may hold that. Delete the item there and run this again."
    finish
    trap - EXIT INT TERM HUP
    say ""
    say "The public half, to pin as MARKETPLACE_KEY. Give it to Kuvo Foreman:"
    say "$public"
    say ""
    say "From then on, don't run this again and don't delete the item in the Vault."
    say "It counts only once the Vault is known to hold the other half. With it pinned, have Kuvo Foreman run"
    say "this through vault_run, and use it only if that says the key is the pinned one:"
    say "  node scripts/marketplace-list.mjs check-key"
}

main "$@"
