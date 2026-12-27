# Verified removal and recovery

How a computer's removal from a setup stays safe, and what's left of the retired daily backups.

## Removal ownership

The current primary can commit revocation from a paired client through a member while the source is offline. The receiving Box applies revocation to ordinary Relay list, download, deposit and erase. The returning source can exchange operation-scoped removal mail. A plain wipe of a source with automatic Relay backups enters `choose-export`. The persisted refusal also applies to delayed instructions after the backup setting changes. Authorizing a disk or SSH export on the primary's local app preserves the revocation and resumes the same removal. The paired client can observe progress and the committed receipt.

A removal waits with the relay for a computer that's off, for a year at most (PROTOCOL.md, "Unlink and wipe"). A removal is called done only once the relay knows who is in the setup now: from then on the removed computer can't lead. The relay can hold it back, but not make, change or prolong one. What remains: if someone cancels an erase and the relay is dishonest, it could still hand out the one from before, for as long as that one held. And whoever has both the relay and a computer that the removed one still trusts, as it was away, could make one.

The source binds prepared work to the setup, source identity, removal operation, accepted export choice and source generation. A stopped writer can still flush new data. The wipe worker rechecks the source after shutdown and authenticates the exact archive from its target before the erase commit. The source backup lock serializes this readback and commit with source-side explicit erase. For a configured pre-wipe backup the worker journals the exact point and reads it back after stopping writers and on a retry. For a prepared removal the current source inventory must still agree with the verified generation. A lost destination or changed generation leaves source bytes in place. A live removal-only worker can receive the retry after the normal keeper stops. If that listener disappears before the erase commit, restart the source's existing installation via its keeper (Kuvo Helper on a current own-home Mac), so the resident can resume removal delivery. Once the durable journal enters the erasing phase, a restart finishes detaching and erasing the approved inode and reports completion from the receipt outside the old installation.

Automatic disk configuration requires a separate filesystem, and the configured filesystem identity is checked before readback. A revoked Relay source requires a separate filesystem or an SSH export to an enrolled computer. The source keeps that requirement across revisions and changes to the local schedule. Other explicit one-time exports can use a folder outside the source's erase boundary on the same volume, which survives the Kuvo wipe and shares the volume's physical failure risk. The device check distinguishes filesystems. Whether those filesystems share physical media depends on the deployment. SSH destinations still require the chosen computer's identity for the deposit. The source-side lock cannot prevent independent deletion or physical loss of the target after readback. A plain removal when no backup is configured remains supported and provides no recovery point.

## Retired daily backups

Kuvo no longer makes backups or restores them. A computer whose removal was accepted while it had
them can still have an exact point in its journal: that archive is read back from its disk and
authenticated before anything is erased (`box/crates/kuvo_setup/src/backup/wipe.rs`), and one that
can't be read or doesn't match stops the removal. Its key stays in the computer's private
`backup/configuration.json` (mode 0600) and is never printed. Archives already saved on a disk or
another computer are never touched.
