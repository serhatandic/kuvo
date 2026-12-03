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
