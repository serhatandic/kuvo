#!/bin/bash
# Makes the key the Marketplace list is signed with. For its owner, once, in Terminal on a Mac:
#
#   scripts/make-marketplace-key.sh
#
# It says how to fill in the Vault's item, an API key named KUVO_MARKETPLACE_KEY, and waits for Return.
# Then the private half goes on the clipboard, marked so clipboard histories leave it out and other
# devices don't get it. Paste it there, save, and press Return again: the clipboard is cleared, and only
# the public half is printed (not if anything else was copied meanwhile). The private half is never
# shown, nor in a file or on a command line. (Kuvo has no command that adds to the Vault, so
# nothing that runs on this Mac can: the clipboard is the way in.)
#
# Then pin the public half: MARKETPLACE_KEY in box/crates/kuvo_keeper/src/marketplace_key.rs. The pin
# counts only once `node scripts/marketplace-list.mjs check-key` passed through vault_run.
set -euo pipefail
{ set +x; } 2>/dev/null
unset HISTFILE
say() { printf '%s\n' "$*"; }
die() { printf '%s\n' "$*" >&2; exit 1; }
[[ "$(uname -s)" == Darwin ]] || die "Run this on a Mac."
[[ -t 0 && -t 1 ]] || die "Run this yourself, in Terminal: it waits for you, and nothing else should read what it says."
command -v node >/dev/null || die "Node.js is needed. Nothing was made."

# Made in memory, as one line: its private half (PKCS #8, base64), a space, its public half.
pair=$(node -e '
const { privateKey, publicKey } = require("node:crypto").generateKeyPairSync("ed25519");
const half = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("base64");
process.stdout.write(privateKey.export({ type: "pkcs8", format: "der" }).toString("base64") + " " + half);
') || die "The key couldn't be made."
public=${pair#* }

# The clipboard, for this Mac only. What's put there comes on stdin, never as an argument.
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
clear_it() { printf '%s' "${pair%% *}" | clipboard clear >/dev/null 2>&1 || say "Clear the clipboard yourself: copy anything else." >&2; }

# (All there is to type or copy, the item's name too, comes before the key is on the clipboard:
# copying anything after that would take its place.)
say "In Kuvo, open Settings > Vault > Add… > API Key, and fill in all but the key:"
say "  Name:              KUVO_MARKETPLACE_KEY"
say "  Who can use it:    Only Some: Kuvo Foreman"
say "Then press Return here: the private half goes on the clipboard."
if ! read -r -s -t 600; then die "Stopped waiting. Nothing was made."; fi

trap clear_it EXIT
trap 'exit 130' INT TERM HUP
[[ "$(printf '%s' "${pair%% *}" | clipboard put)" == ok ]] || die "The clipboard couldn't be used. Nothing was kept."
say ""
say "It's there. Paste it as the item's key and save the item, copying nothing else before that."
say "Then press Return here. (The clipboard is cleared then, or after 10 minutes.)"
if ! read -r -s -t 600; then die "Stopped waiting. If you saved it, delete it in the Vault and run this again."; fi
[[ "$(printf '%s' "${pair%% *}" | clipboard held)" == ok ]] ||
    die "Something else was copied meanwhile, so the Vault may hold that. Delete the item there and run this again."
clear_it
trap - EXIT
say ""
say "The public half, to pin as MARKETPLACE_KEY:"
say "$public"
say ""
say "It counts only once the Vault is known to hold the other half. With it pinned, have Kuvo Foreman run"
say "this through vault_run, and use it only if that says the key is the pinned one:"
say "  node scripts/marketplace-list.mjs check-key"
