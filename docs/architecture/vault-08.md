# Vault in 0.8

## Computer-held key

Rust computers advertise `vault.system-key`. For this feature the app does not
call `POST kuvo/vault/key` (the legacy route refuses to export a system-held
key). Add the first item directly with `POST kuvo/vault/items`: the answer
contains `item`, not `key`. Existing authenticated client proof requirements
still apply; do not use an agent's tool connection for client actions.

`GET kuvo/vault` returns `state`, `items` and `grants`. When
`state.made` is false and `state.locked` is false, allow adding the first
item. A made vault opens automatically after a restart. If a legacy vault is
locked, supply its old key once to `POST kuvo/vault/unlock` (`{key}`).
If the old key is unavailable, show that the saved items remain intact but
cannot be read yet. A safe store failure refuses a mutation rather than keeping
an unprotected key. No new unlock key is handed to a client.

The existing wrapped file format stays unchanged on machines, and a desktop
Mac's existing Keychain-backed vault stays readable via Kuvo Helper. The old
key route and the optional item-answer key field remain in the shared schema
for earlier versions.

Linux requires an available, unlocked Secret Service (via `secret-tool`); a
headless computer with no such service reports that its safe store is
unavailable rather than saving an unprotected key. Windows uses the current
account's DPAPI. A legacy key is retained in the safe store only after it
successfully authenticates the unchanged wrapped key.

A healthy empty vault may be created during backup import, after the recovery
key authenticates the archive. Uninstall that retains the computer's home
must keep its vault readable. Full removal of the external system-store entry
needs to follow the explicit home-removal path.

Without a sandbox, the OS account is the trust boundary. The vault must not
send plaintext to an agent, its model, its environment or its working files.
This does not isolate deliberately misbehaving programs sharing the same OS
account from that account's system store or other processes.

## Bring 0.7's saved website sign-ins over (existing box contract)

Only show this action on the Mac where the old sign-ins were saved. Read
`GET kuvo/box/rehome`. When `state: "done"`, `way: "move"` and
`owed` includes `"passwords"`, offer the import. Explain before starting
that macOS may ask to allow Kuvo to read the old Keychain entries. Start it
with `POST kuvo/box/rehome`, body `{"signIns": true}` from the authenticated
local app. A new run responds 202; an already-running run responds 200.
Poll the status while `signIns.state` is `"asking"`. On `"done"` or
`"failed"` use `signIns.added`, `signIns.kept` and `signIns.message`
when present. An entry that cannot be verified in the vault remains in the
older Keychain; no silent loss. Refresh the vault after the import.

## Setup-wide list and computer-local copies

`vault.copies` means the authenticated client's `GET kuvo/vault` returns the
main computer's accepted list, through whichever computer the client reaches.
New fields on an item are optional for older computers:

- `origin`: public key of the computer where it was first saved.
- `onlyOnComputer`: public key of the computer that alone holds its secret;
  absent for a shared item.
- `availableHere`: whether this computer has the accepted local value.
  False can mean an item is only on another computer or this computer has
  not received its copy yet.

Add and edit use the existing item routes; supply `onlyHere: true` to keep
its value only on the computer receiving the request, or `false` for all
computers (the default on Add). The list includes local-only metadata, not
the values from a different computer. For editing/showing a local-only
item, reach its `onlyOnComputer`; do not ask the client to transfer the
secret. Removing an item removes it from the accepted list and retires
the local copies as computers reconnect. A computer added later asks for
the accepted copies. Shared values are received over authenticated encrypted
peer mail and sealed with the receiver's vault key; the signed setup
catalogue carries metadata and permissions only.

A computer can use its last received copy while offline. Setup-wide edits
need the current main and supported setup members; show the route's
explanation rather than silently saving a divergent list. If a change was
accepted but its local copy is still being kept, refresh the list rather
than repeating Add. If an older vault is locked, its one-time key is needed
before bringing its items over. Older separate items with duplicate names
are both kept; the non-main copy takes a suffix with its computer name,
with the rename recorded in its activity.

The existing grant route still accepts `item`, `who`, and `how`. A shared
project grant has a `computer` key in its returned metadata, so equal-looking
folder paths on different computers aren't the same grant. The receiving
computer identifies the project grant's computer. Existing integration
connection credentials remain computer-local (they are not vault-list
items to replicate).
