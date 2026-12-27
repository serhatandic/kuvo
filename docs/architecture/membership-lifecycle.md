# Leaving and joining a setup

A standalone desktop can bring work with a code. Check `eligible` in
`kuvo_setup/src/installer/join/desktop.rs` before assuming a nonempty computer can't join.
The installer also checks for work that appeared during an unfinished claim. A claim
made for an empty computer can't silently take that work along.

## Re-enrollment after unlink

- Leaving a setup keeps device denials by issuing setup and exact pairing ID.
  Legacy documents with an identifiable enroller can use that issuer as a
  fallback. Older retained rows whose provenance has already been lost stay
  as local, exact-generation denials. They are never published as a new setup's
  revocations. A fresh pairing ID can authorize the same device again.
- Signed device documents (wire name `phones`) carry their setup ID in the signed body. A known issuer
  changing setup IDs must explicitly scope subsequent lists. Legacy documents
  from issuers with an unambiguous scope continue to work. Verified denials for
  the former setup remain effective when a member rejoins it. Relay closes an
  open session when its pairing ID is replaced. The old computer
  roster entry and retired key pair remain revoked at the primary.
- An app's access is held by the computer that let it in (`by` in its row) and ends with it. A
  removal takes both out in one save (`Membership::end_unvouched`), and `Link::grants` refuses a row
  whose computer left wherever it's still listed, as after a removal by an older main. The app isn't
  denied: with its computer back in a setup, it pairs again.
- A row without `by` is from a main of a release before the record. Only an updated main ends it: an
  app asks to be paired again once each time it's turned away, and an older main would answer with the
  same row. So a member keeps taking it, whichever computer updates first.
- A restart between unlink and join can bootstrap a standalone setup. That never
  turns foreign revocation history into independent work. A new setup code request on a machine-layout Box
  persists fresh credentials for that code, including when an older detach
  left no evidence on disk. Only a computer with work of its own that was never
  in a setup keeps its key, the one that's approved. Retrying the same claim reuses those keys.
- Keep the checks for old unlink records in `installer/join/checks.rs`. Unreadable stores
  don't establish an empty inventory. A missing baseline can't prove work unchanged.

The unlink baseline keeps the existing file identity, size, and change-time
stamp for managed work. Current Boxes also record a logical OpenCode SQLite
digest when they can verify the committed contents. A WAL checkpoint, row
reordering, or change to SQLite planner statistics can pass admission if the
schema, stored values, and rest of the work inventory still match. The Box
uses the physical stamp first and rechecks it after a logical comparison.
The scan is limited to 64 MiB of OpenCode databases and journal files combined, with
a 1.5-second row and table scan budget. A change that exceeds that budget,
uncertain reads, nonregular files, and changed databases recorded by preceding
Boxes can still require a merge. Non-database files use the physical stamp,
and external project trees are outside this admission inventory.

The desktop keeps a standalone computer's identity unless the current key
matches `departedKey`. For that computer, a request with a valid checksum
prepares fresh relay, signing and static keys and a standalone checkpoint.
Checking status, dismissing the form and typing an invalid code change nothing.
The setup owner writes the link under its usual lock. The setup commit
selects the keys, their public `keyNow` and the checkpoint together. The
resident reconnects its relay, replaces the credentials it uses for custody
and only then makes the short-code request. Denial or expiry leaves this
standalone identity in place. It still takes approval to join.

What a computer that leads its setup alone brings along (`installer/join/desktop.rs`, `eligible`):
its work, labels, personalities and skills in the request (`carried::Work`); its subagents and
instructions, offered once it's a member; and its Vault, item by item, once it has the setup's list.
`setupsLedAlone` in its link names the setups with a Vault list it led alone, with its key there: everything in their
Vaults counts as its own, also what a computer it removed had made. Computers it had once don't keep
it from joining. What it brings is its person's own now, also where the setup deleted a subagent, skill or
integration of that name before: it's added, never taken for an old copy (`subagentsBrought` in its link). What their setup kept of them (names in Insights, installer receipts) ends with it. It
waits only while a removal is neither with its computer nor with the relay. It's refused where the setup
holds data this version doesn't know, a conflict, or a departure from before 0.8.0.

An unlink clears the sign-ins and keys a computer without the app has. A Mac
lets go of the setup in the same way and keeps its own: they go only as Kuvo
is removed from it.

On a Mac the authenticated helper stages the same versioned Keychain value
in the `phone-link` service under `pending`. The request to `/link/rotate`
supplies `stage` and `previous`. It omits `attempt` so an older helper
refuses it without changing the active keys. A read of `/link/identity`
selects the staged value only when the saved link names its public key.
It then replaces the active item and removes the staged copy. A restart
before the link write keeps the old identity, and one after it completes
the switch. During a trial, `/link/inspect` can select the pending value by
the committed public key without promoting it or repairing the file.
No private Mac key goes in the link.

A Mac with a rotation-capable helper journals each new installer key
rotation before asking the authenticated host. The host publishes an entire new
identity in one Keychain update scoped to that helper. The original public key
and installer attempt identify a retry, even if the host saved the keys and the
reply was lost. The Box stores the journal and public setup identity. Fresh private
keys stay in the helper’s Keychain and the Box’s host overlay.

An independent edit detected after the installer confirmed its claim keeps the
local setup and cancels the provisional enrollment. The issuer checks
the complete peer identity and its accepted enrollment operation before
retiring that key pair through a membership save. The applicant clears the
live cancellation journal once the issuer confirms the exact retirement or
verifies that the invitation added no computer.

With a compatible issuer, installer confirmation puts a commitment to a
random cancellation secret in the accepted membership for the exact setup,
invitation, computer key, signing key, and Relay address. The applicant keeps
the secret locally and erases it when it adopts the setup. The issuer removes
the commitment through an accepted save before acknowledging activation.
Receipt cleanup sends no unlink or wipe instruction and preserves the roster
slot, the retired signing key, and existing setup and pairing revocations.

When the issuer is gone or the claim has expired, run the installed Box’s
`kuvo-box installer-recovery issue` on the applicant under its Box
environment. A refused, expired, or locally edited claim can produce a
receipt. Run `kuvo-box installer-recovery apply` on the setup’s current
main computer and paste the receipt at the prompt. Apply archived receipts
one line at a time. The command contacts the authenticated local Box and
reports retirement after the membership save commits. The current main commits with its normal roster-write authority,
using the relay lease or the sole-computer exception. An unactivated applicant
is ineligible for main authority. An adopted member
keeps its installer retry journal without carrying an enrollment fence into
a later promotion. The original deadline controls the unadopted applicant’s
fence, and a later enrollment keeps an abandoned receipt in the local journal
without extending it.

The accepted membership snapshot carries the cancellation commitment in the
ownership assignments map. Layout-23 predecessor setups could carry it in
the companion map with standby acknowledgement, or in an older roster field.
The current box migrates those fields on a compatible save. A current applicant
keeps activation pending if a rolled-back issuer cannot confirm the portable seal.
Older claims with no surviving
commitment require the usual administrative removal. Issuer loss before the
portable activation save leaves a commitment on the roster. The adopted Box
has erased its secret. A disk restored to its pre-adoption state can still
have that secret, so treat exported receipts and pre-adoption copies of the
claim journal as sensitive until activation or retirement commits.

An older helper needs an update before it can rotate retired keys. Rolling
back to a helper that predates the atomic identity format holds link access
until a compatible helper runs. A historical move back to the 0.7 app expanded the
identity into its three historical Keychain items.

## Released beta.1 Macs

- A released beta.1 Mac sends an unsigned peer list: trust it only from the Mac that enrolled this computer over SSH, and never forward it on as a signed document.
- It is never aged out. It shows as away once the relay lost it (or after 30 minutes unheard) and offers Remove, which goes through `computers/<key>/unlink`.

## Removal and recovery

The main can commit removal while the target is away. Until the relay has the new roster,
the removed computer could still take over. A `202` with `saving` means to follow the
same operation. See [Unlink and wipe](../../protocol/PROTOCOL.md#your-setup) for the
signed instruction, one-year expiry, cancellation and takeover rules. An untrusted relay
can delay delivery or replay a still-valid instruction after a cancellation it withholds.

Unlink leaves local work. A wipe needs its own approval. A writer can still flush data
during shutdown. Never erase on an earlier inventory alone.

Recovery depends on the phase recorded by `kuvo_setup/src/wipe.rs`.

- **Before the erase commit**, if the resident is gone, restart the source's existing
  installation through its keeper. The resident resumes removal delivery and preparation
  (`actor/turns.rs`). A pending marker alone never authorizes erasure.
- **Once the journal says `Erasing` or `Detached`**, a restart finishes detaching and
  erasing the approved directory. Completion is reported from the receipt outside the
  erased tree. See `resume_app_wipe` and `installer_wipe`.

Daily backups and restores are retired. Two paths remain in `kuvo_setup/src/backup`.

- `wipe.rs` authenticates the exact disk archive an earlier removal relied on. The
  configured disk must match and the archive must be separate from the erase boundary,
  without links. If verification fails, leave the data in place. Never print the key in
  `backup/configuration.json`. A wipe without a saved point creates no recovery copy.
- `switch_copy.rs` handles the safety copy before switching from the TypeScript box.

The Vault's [local export](vault-08.md#import-and-export) is separate.
