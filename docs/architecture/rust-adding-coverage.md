# Rust adding and removal coverage

Phase 2.3 covers adding a computer, its enrollment records, and removing it.
Older-home migration belongs to 2.6. This map keeps its callers in view, including
the races that span removal, backup, moves, and an authority change.

## Process scenarios

| ID | Conformance scenario | What it verifies |
| --- | --- | --- |
| C1 | [Two computers agree on membership and a rename travels through the relay](../../protocol/conformance/two-boxes.test.mjs) | A fresh applicant enrolls using an installer code, the computers share the accepted signed roster, and a rename reaches the member. |
| C2 | [An installer code binds one computer, survives a retry, and keeps its identity](../../protocol/conformance/adding.test.mjs) | The issuer stores a token hash, commits membership before a reply lost by the relay, and resumes the same signed identity after a restart. Activation is durable and a different applicant cannot reuse the code. |
| C3 | [An unsupported installer code leaves the new computer’s home untouched](../../protocol/conformance/adding.test.mjs) | Both unsupported prefixes fail before any layout or identity write. Native Windows also rejects each prefix before creating the installation directory or changing its permissions. |
| C4 | [A Rust applicant leaves an older home for the move](../../protocol/conformance/adding.test.mjs) | A valid code reaches the applicant's layout gate. The older marker stays byte for byte and the applicant does not start migration. |
| C5 | [The probe distinguishes older and current installations on the same computer](../../protocol/conformance/setup-judge.test.mjs) | Both binaries classify saved cards and legacy link lines, including the local computer, another setup, an old phone pairing, installations with incomplete metadata and a future card. |
| C6 | [The main retires only the provisional computer named by a cancellation receipt](../../protocol/conformance/adding.test.mjs) | A stopped installer prints its expired claim’s receipt. The main refuses a forged receipt, retires the exact entry once and allows a new enrollment with fresh keys. |
| C7 | [A seed keeps existing sign-ins and keys and takes portable credentials once](../../protocol/conformance/adding.test.mjs) | The local seed refuses future formats, preserves existing credentials, skips renewing tokens and chooses integration settings from the installed catalog. |
| C8 | [Local discovery chooses the existing machine](../../protocol/conformance/setup-judge.test.mjs) | The startup command chooses an existing current or earlier machine without making an app home, ignores a stopped installation marked off, and waits for an unfinished move. |
| C9 | [SSH Add trusts the selected host and starts an enrolled resident](../../protocol/conformance/ssh-adding.test.mjs) | The TypeScript and Rust SSH fixtures wait for explicit trust, install and enroll the computer. Rust applies the selected settings and keys, starts the pinned engine and imports only selected portable sign-ins before joining. It uses trusted catalog settings and rewrites key references for the new computer. Add preserves one member across two verified addresses, leaves separate earlier app work beside that member alone, and refuses a copied machine ID with a different box key. A member follows attempts on the main, survives a lost start reply, answers the host key question, and deletes the failed WSL 1 attempt. |
| C10 | [Installer enrollment copies only the selected sign-ins and keys](../../protocol/conformance/adding.test.mjs) | Checklist IDs omit secrets and rotating sign-ins. The issuer seals the selected seed at rest. The selected sign-in and key stay fixed when their source values rotate. A multipart seed resumes after a failed engine write. When the completion reply is lost after the seed is imported, restarting with the same code retries only the acknowledgement and retires the issuer's saved seed. |
| C11 | [A member lists the main computer’s keys and issues an installer code through it](../../protocol/conformance/adding.test.mjs) | A member shows the main’s checklist, keeps the token on the requesting side and retries a lost reply with the same invitation hash. The selected copy is already sealed and stays usable after its source key changes. |
| C12 | [SSH Add explains connection failures before the account is changed](../../protocol/conformance/ssh-adding.test.mjs) | The same scenario runs against both residents with an SSH stand-in. It covers a missing host, a change to an independently trusted key, and refused SSH credentials after explicit trust. |
| C13 | [SSH Add suggests configured addresses and rejects invalid inputs](../../protocol/conformance/ssh-adding.test.mjs) | Both residents read ordered OpenSSH includes, omit patterns and saved aliases, refuse invalid addresses, and report a missing release. |
| C14 | [SSH Add keeps an unreadable machine list](../../protocol/conformance/ssh-adding.test.mjs) | Both residents refuse Add for an unreadable list or a missing list with saved links. They preserve both records and never run SSH. |
| C15 | [An interrupted installer cancels after the computer saves its own work](../../protocol/conformance/adding.test.mjs) | An empty outbox allows enrollment. Both residents preserve the independent setup and bot. The main closes an unused invitation even if confirmation is replayed, or retires the exact provisional member and replays its canceled answer after restart of the installer. |
| C16 | [Local discovery keeps the app’s own installation](../../protocol/conformance/setup-judge.test.mjs) | Both binaries recognize the same startup markers, distinguish the same and different setups, read an older engine location, and reject missing inputs and a future card. |
| C17 | [Local discovery sees an active Unix keeper and ignores it after startup is removed](../../protocol/conformance/setup-judge.test.mjs) | Both binaries recognize the running keeper and classify it as gone when its startup file is absent while the process still runs. |
| C18 | [A new main retires a provisional installer computer from its replicated claim](../../protocol/conformance/adding.test.mjs) | The successor takes over while the issuer is offline, refuses a receipt naming the observer, and commits and replays the exact retirement. The observer and former issuer follow it, the old confirmation cannot restore the entry, and a clean copy enrolls with fresh keys while the applicant’s saved work stays independent. |
| C19 | [Installer status distinguishes a fresh account, a machine, and an interrupted installation](../../protocol/conformance/setup-judge.test.mjs) | The deployed status command handles an empty home, disposable files, a machine with or without older app data, a removed machine, and an interrupted Linux making with leftover keys. When both installations exist, it gives the released explanation and preserves both sets of data. |
| C20 | [SSH Add leaves an older account reservation in place](../../protocol/conformance/ssh-adding.test.mjs) | The two implementations preserve the older marker and stop before reading or changing the existing installation. The failure gives the same manual recovery instructions. |
| C21 | [SSH Add excludes another attempt and reports a failed reservation release](../../protocol/conformance/ssh-adding.test.mjs) | A second Rust Add to the same account through another address cannot reach installation. The first finishes. A failed release leaves the committed computer visible, cancel preserves the abandoned marker, and confirmed recovery replaces it while keeping the same member. A real Rust enrollment into WSL also recovers the marker through an alternate SSH address, then unlinks and re-enrolls with fresh keys. |
| C22 | [SSH Add cannot replace a recovery marker changed while it was asking](../../protocol/conformance/ssh-adding.test.mjs) | Both boxes reject a stale question number and preserve a different marker installed while waiting for confirmation. Real OpenSSH into WSL also verifies that a live writer keeps its lock and the changed marker survives. |
| C23 | [SSH Add reports a failed account reservation](../../protocol/conformance/ssh-adding.test.mjs) | Both boxes preserve the target of an invalid lock symlink and report the same refusal. In real WSL, a read-only scratch directory rejects marker creation. The SSH diagnostic goes to the log and remains out of the reply. |
| C24 | [SSH Add preserves an independent installation that appeared after the probe](../../protocol/conformance/ssh-adding.test.mjs) | With an empty selection, SSH Add copies the model and drops inline tokens, unselected keys and sign-ins. An already started Add sees the independent setup before enrollment. Its refusal leaves the saved membership and existing credential intact. The TypeScript reference reproduces the same race. |
| C25 | [The existing SSH address cannot restore a member removed while Add was checking it](../../protocol/conformance/ssh-adding.test.mjs) | The alias starts under the old membership revision. A live main unlinks the member while the probe waits. The stale Add refuses the old key after the signed revision advances, and the saved address stays removed. |
| C26 | [SSH Add asks a Mac to update when it still has older Kuvo Code data](../../protocol/conformance/ssh-adding.test.mjs) | Both implementations refuse before placing a release or enrolling a new computer when they find the earlier database or keeper marker. Rust also verifies that cache files alone allow enrollment and that an enrolled member with separate older work can still be found at another SSH address. |
| C27 | [A transient addressed SSH Add refuses start, answer and cancel after authenticating](../../protocol/conformance/ssh-adding.test.mjs) | Both binaries give the same 409 through the real Noise exchange. An unpaired device gets the implementation's existing refusal. Rust also rejects an unsealed request and a grant revoked during the exchange, and passes an ordinary request to a resident that starts during the wait. |
| C28 | [SSH Add asks again before replacing a changed key that Kuvo trusted](../../protocol/conformance/ssh-adding.test.mjs) | Both boxes preserve the private saved key on Cancel and refuse an approval after another change replaced that entry. Fresh approval replaces the correct host’s key and keeps aliases and the account’s own known hosts. Real Windows OpenSSH reports the expected fingerprint and accepts the explicitly approved trust before the deliberately disabled login is refused. |
| C29 | [SSH Add checks the paired device again before sending sign-ins](../../protocol/conformance/ssh-adding.test.mjs) | A real paired Noise connection submits Add to a Rust resident. The target starts its staged engine with the selected key already written. Revoking the original grant during startup prevents the sign-in transfer, stops the engine and removes the staged keys. The reference passes its probe and startup revocation scenarios. |
| C30 | [SSH Add recovers a disconnected credential writer](../../protocol/conformance/ssh-adding.test.mjs) | The SSH client dies by signal or returns 255 while the target still writes. An alias cannot acquire the active lock. Once the writer settles, explicit recovery resumes the same copy, rejects a different checklist, and enrolls the same account without duplicating its sign-in. |
| C31 | [Stop and failed enrollment roll back the staged SSH engine and credentials](../../protocol/conformance/ssh-adding.test.mjs) | Stop waits for the guarded writer before cleaning up. A separate attempt fails at enrollment after copying. Both remove staged keys and SQLite sign-ins, stop the verified engine and leave no member or receipt. |
| C32 | [A failed SSH Add leaves a previously uninstalled computer's credentials and settings in place](../../protocol/conformance/ssh-adding.test.mjs) | A prior machine identity keeps the computer out of the fresh-copy path. Add reports that the target keeps its own settings, leaves its keys and sign-ins byte for byte, and touches no staged credential state when joining fails. |
| C33 | [An SSH-enrolled member follows the next primary after reconnecting](../../protocol/conformance/ssh-adding.test.mjs) | Two Rust computers move the main role twice before adding a third via SSH. The new resident starts at the accepted epoch. After another handover while it is offline, it reconnects and accepts the new signed authority while keeping its own identity. The TypeScript reference gives the current signed roster as SSH does before testing the same catch-up. |
| C34 | [Ordinary installer and SSH enrollment leave a used independent setup intact](../../protocol/conformance/adding.test.mjs) | Both implementations give the deployed installer a valid code for a different setup, then exercise the SSH enrollment command. A saved session makes both attempts refuse. The original setup keys and session bytes stay intact, and the issuing computer's roster stays unchanged. Rust passed on Mac, WSL and native Windows. |
| C35 | [SSH Add recovers a selected integration after the target saved its settings](../../protocol/conformance/ssh-adding.test.mjs) | A matching interrupted copy already has its own model, settings and key. Recovery applies the missing integration from the receiving computer's trusted catalog, preserves the existing key and settings, and sends no sign-ins. The reference's key-only retry case passes. |
| C36 | [SSH Add keeps sessions written while the pinned engine is staged](../../protocol/conformance/ssh-adding.test.mjs) | The installer checks the legacy `session` and current `session_v2` tables, matching TypeScript. Rust tests exercise both database versions through the guarded copy and retry. A new session written during staging blocks enrollment and survives credential rollback. One live Windows OpenSSH Add enrolled a disposable WSL Ubuntu account with the pinned OpenCode 2.2.6 engine, persisted only the selected key and synthetic sign-in, and released its staging markers. |
| C37 | [Each computer offers what can be done with it from here](../../protocol/conformance/two-boxes.test.mjs) | Both boxes offer Rename and Remove for the same rows, with the same words, removal choices and hand-over sentence. A lone main offers only Rename where its folder can't be wiped from here. A rename asked on a member is made on the main (Rust refused it before: "The setup changed before this could be saved."). |
| C38 | [A rename on a beta.1 machine is handed to the Mac that keeps its records](../../protocol/conformance/compat.test.mjs) | A stand-in beta.1 Mac on the relay seals its mail with the release wire format. A rename of the Mac itself is refused, a Mac without `computers.manage` is asked to update, and once it announces the feature the rename travels to it and its answer comes back. Nothing is saved on the machine. |
| C39 | [A conversation on another computer is read live, and from its last copy while that computer is away](../../protocol/conformance/two-boxes.test.mjs) | Both boxes follow another computer's conversation over peer mail: where it is, the conversation itself and its newest page come from the computer that owns it, and that computer reads its own the same way. Once it stops, the newest page is answered from the copy kept as it was carried, marked away. A follow listens only while someone follows. |
| C40 | [Uninstall from a saved SSH address commits a signed wipe and waits for confirmation](../../protocol/conformance/ssh-adding.test.mjs) | The member has never been heard from: both boxes list it as away with Remove. Once its SSH address is saved, both offer Unlink and wipe with the same confirmation, and that action completes. |
| C41 | [A paired device changes an item another computer keeps, decided once for each operation](../../protocol/conformance/work-queue.test.mjs) | A desktop paired with Studio changes an item Lab keeps. Studio sends it with the device's grant, and Lab, a member that never had a first run, applies it and keeps its decision under `run/owned-data/mutations`, in the form moves carry. The same operation again is answered from that decision without a second change; the same operation for another change is refused on Studio before it's sent. A delete that names no operation goes as its own. A decision begun and never finished is answered as claimed, two devices sending one operation at once bind it to one change, and the main that hears first of a device's revocation keeps that device's change as refused. |
| C42 | [A paired device's change to an archived conversation on another computer is decided there once](../../protocol/conformance/settings.test.mjs) | A desktop paired with Studio unarchives a conversation Lab keeps. Studio sends it with the device's grant and Lab keeps its decision for the conversation (`forwardedSessionDecisions`). |
| C43 | [A paired device unlinks a computer through a member, decided once on the main](../../protocol/conformance/removal.test.mjs) | A desktop reaching Workshop unlinks Lab. The main keeps its decision (`forwardedPrimaryDecisions`, ref `membershipAndAccess`) and answers the same operation again from it. Once the main has revoked the device, before Workshop hears, the device's next unlink is kept as refused and the computer stays. |
| C44 | [A machine refuses a settings seed in a format it doesn't know before writing](../../protocol/conformance/compat.test.mjs) | `box adopt`, the verb a released Mac runs over SSH, refuses format versions 2, 77, `null` and `"1"` before writing anything, and takes both the earlier seed (no format) and the current one. Rust took any seed before. |
| C45 | [Unlinking the main of two computers hands its role to the other, which unlinks it](../../protocol/conformance/removal.test.mjs) | The main's Remove hands over first and answers 202 with who becomes main. The computer taking over keeps the unlink (`unlinkAfterHandover`) until it leads, then unlinks the old main and forgets it; the old main lets the setup go. Rust refused before ("Change the main computer before unlinking it."). |
| U1 | [The main revokes an offline computer once and keeps the unlink receipt after restart](../../protocol/conformance/removal.test.mjs) | The accepted roster immediately excludes the peer and retains its tombstone. Replaying the operation returns the same signed receipt and leaves the membership revision alone. |
| U2 | [A released computer enrolls again when its retained work is unchanged](../../protocol/conformance/removal.test.mjs) | A member starts a standalone setup with a retained database. Rust refuses new work and accepts a checkpoint and rebuild with identical rows. Both runs keep the old device revocation and retire the old signing key. Replaying the installer code keeps the new enrollment. The TypeScript run also observes the Usage scope rewrite. |
| U3 | [A departing member clears credentials and keeps its work before acknowledging unlink](../../protocol/conformance/removal.test.mjs) | A machine retains sessions, clears local sign-ins and keys, and can re-enroll. A Rust machine persists the unlink fence when a SQLite sidecar blocks cleanup and retries after restart. |
| U4 | [A main with incoming devices off still revokes a device and delivers a machine unlink](../../box/crates/kuvo_setup/tests/live.test.mjs) | A Rust main reads the persisted off setting through the Mac Helper path. It refuses a new pairing, publishes a signed desktop revocation and finishes a machine unlink while the setting stays off. The live Noise check closes the desktop’s open session on the member and rejects its reconnect. |
| U5 | [Uninstalling a stopped machine clears its desktop identity and sign-ins but retains work](../../protocol/conformance/removal.test.mjs) | `uninstall --check` inspects a stopped machine. Uninstall retires the desktop and credential files, marks the machine off, preserves work and can be repeated. Live shutdown, startup entries, backup preparation and remote uninstall remain open. |
| U6 | [A member forwards an unlink and receives the main’s saved decision](../../protocol/conformance/removal.test.mjs) | The relay holds main-to-member traffic through the commit. Both remaining computers receive the acknowledgment. The removed computer runs standalone and keeps its session and bot files. Direct replay returns the same signed decision without advancing the membership revision. |
| U7 | [The only computer commits a wipe and erases only its old installation](../../protocol/conformance/removal.test.mjs) | A standalone Unix resident returns the signed reinstall offer, stops accepting clients and retires its directory. A sibling reached through a symlink stays intact. Rust enrolls again at the same path with fresh keys. The scenario uses an isolated account, no keeper, and no configured backup. |
| U8 | [A Rust wipe resumes against its detached directory and leaves a replacement alone](../../protocol/conformance/removal.test.mjs) | A fresh process can finish erasing the authorized directory after a crash. The receipt's stored device and inode must match, and the new installation at the original path stays intact. |
| U9 | [Local uninstall refuses a running main computer before clearing its identity](../../protocol/conformance/removal.test.mjs) | Both binaries refuse before deleting the desktop identity or writing an off marker. The running primary and member keep their setup and the same desktop grant. In the live Noise check, the same connection to the member answers before and after the refusal. |
| U10 | [The installer waits for an authorized wipe before offering reinstall](../../protocol/conformance/removal.test.mjs) | Both installers wait for a pending wipe, a competing owner or a mismatched directory identity. They finish an authorized detach, preserve a replacement and continue to offer reinstall. U7 verifies successful Rust enrollment consumes the offer. |
| U11 | [Uninstall reports the desktop identity failure first and can be retried](../../protocol/conformance/removal.test.mjs) | When identity and sign-in cleanup both fail on a stopped Unix machine, the command reports the identity error. After permissions are repaired, retry removes the identity and preserves work. |
| U12 | [A member misses two handovers and sees the former primary unlinked](../../box/crates/kuvo_setup/tests/live.test.mjs) | The offline member accepts the latest epoch and both receipt pages. The current primary commits the former primary’s unlink in that epoch. The former primary keeps a new standalone setup and both remaining computers receive its acknowledgment. |
| U13 | [The computers list shows signed pending wipes and omits resolved removals](../../protocol/conformance/removal.test.mjs) | Both residents project the signed removal details into the computers list. The removed key stays out of the computers list and a lost disk does not appear among pending wipes. |
| U14 | [An offline wipe stays pending across a restart until a lost disk is recorded](../../protocol/conformance/removal.test.mjs) | A member forwards the wipe to the main and receives the signed pending row while the target is offline. The main restarts, replays the lost-disk decision, and keeps the revocation. The forwarding member removes the pending row after receiving the resolution. |
| U15 | [An unsupported wipe can be cancelled after the source holds its work for review](../../protocol/conformance/removal.test.mjs) | The source refuses the signed wipe and holds its work for review. After accepting a signed cancel instruction, it starts a standalone setup, acknowledges the decision, and preserves its saved session. |
| U16 | [A member set aside by its main computer cannot pair a desktop](../../protocol/conformance/removal.test.mjs) | Both residents refuse the device with the same explanation. The device receives no grant and no request is queued for the main. |
| U17 | [A detached app member wipe retries Keychain cleanup before deleting work](../../box/crates/kuvo_setup/tests/wipe_app.rs) | On macOS, the member hook runs after recording detach. A failed call preserves the old data, a replacement is left alone, and retry finishes the member receipt without writing a reinstall offer. |
| U18 | [A removed Unix member wipes on reconnect and retries its sealed completion](../../protocol/conformance/removal.test.mjs) | Both boxes preserve the revocation while the source is offline. After erasing the source, the worker retries the same removal frame from a fresh reply identity after the relay disconnects. The durable completion holds neither old private key. The main verifies and records the completion and acknowledges it to the fresh identity. |
| U19 | [An app-owned Mac completes last-computer and member wipes](../../protocol/conformance/removal.test.mjs) | An isolated Helper clears integration keys while the original folder exists. The accepted wipe records the original inode before stopping its keeper. Keychain cleanup precedes detach for a last computer and follows detach for a member. Both finish the right receipt, preserve sibling data, and offer local reinstall only after a last-computer wipe. |
| U20 | [An offline member keeps its data until its configured pre-wipe backup can be verified](../../protocol/conformance/removal.test.mjs) | After the signed offline removal, the source logs the unavailable configured disk and keeps its unprepared wipe and local work. When the disk returns, both boxes publish and verify a pre-wipe archive, erase the source, and replicate the completion to the observing member. |
| U21 | [A live Unix member uninstalls after its main revokes the local desktop](../../protocol/conformance/removal.test.mjs) | The local CLI waits for the main's signed revocation before stopping the member, removes the local desktop identity and keeps its work. A live Noise session open on the Mac main closes and the revoked identity cannot reconnect. |
| U22 | [Uninstall from a saved SSH address commits and waits for a signed wipe](../../protocol/conformance/ssh-adding.test.mjs) | Both current setups require an address bound to the member’s key. They revoke the offline member, clear its saved address, report the signed commit, and finish when the member erases and acknowledges. Stop after the commit leaves the attempt active. Recording a lost disk ends the attempt with an unconfirmed erase and preserves its receipt. |
| U23 | [Unlink keeps its signed revocation when forgetting the SSH address fails](../../protocol/conformance/ssh-adding.test.mjs) | Both boxes commit access revocation before editing the address list. An unwritable list produces an error with the saved proof. After restart, repeating the operation clears the address and its pending cleanup record without advancing membership again. |
| U24 | [A removed Unix member completes a pending wipe after the main computer hands over](../../protocol/conformance/removal.test.mjs) | Both boxes carry the same pending operation to the successor. The original source comes online in the old epoch, gets the successor’s signed checkpoint over removal mail, and wipes. The successor records the signed completion, and the former main sees the pending row disappear. |
| U25 | [The installer finishes an authorized stopped Mac wipe without its helper](../../protocol/conformance/removal.test.mjs) | A failed keeper stop leaves the authorized stopping receipt and app data. After the owned resident and Helper are stopped, the installer status command resumes the same operation, clears the test Keychain entries and erases only the old app folder. Both implementations leave the same reinstall offer and receipt. |
| U26 | [An app-owned Mac keeps its data if the verified backup disappears during keeper stop](../../protocol/conformance/removal.test.mjs) | Both boxes verify the configured disk backup before stopping. The fixture disconnects it during keeper stop. Last-computer Keychain cleanup precedes the final readback, which fails and leaves the data, stopping receipt and local diagnostic. Restoring the disk lets installer status finish the same operation with the same archive bytes. |
| U27 | [A revoked Relay-only member holds its work until a separate export is chosen](../../protocol/conformance/removal.test.mjs) | Both boxes record the signed `choose-export` review. Restarting the source after removing the Relay backup configuration does not make the original wipe safe to run. The source answers a fresh removal instruction with the same review, then accepts a signed cancellation and keeps its saved work. |
| U28 | [Only the local app can resolve a pending wipe on the explicit wipe route](../../protocol/conformance/ssh-adding.test.mjs) | Both boxes refuse preparation, retry, replacement and resolution from a real paired Noise client, including a request with a forged local-app header. A paired client can replay the plain signed wipe. A local app can record a lost disk only on the explicit wipe route, which retains the revocation and clears the pending row. |

## Stored and inherited cases

- `run/link.json` retains the TypeScript invitation, claim, activation and
  signed membership formats. Layout 23 carries provisional recovery commitments
  in `ownershipRecovery`. The applicant adopts a signed roster and reads the
  main’s checkpoint and shared replica through the existing peer exchange.
- The Rust installer writes machine identity under the resident’s home lock.
  Rust reads the historical and Usage-scoped TypeScript release baselines. It
  uses committed SQLite rows when the physical database stamp has changed.
  Mac Helper-owned key rotation and relocated credential stores remain open.
- The existing card writer has process coverage under [setup R1 and R2](rust-setup-coverage.md).
  C5 covers remote probe verdicts. C8 covers the local startup decision before
  a home is written. The fresh SSH probe runs on the remote account. Discovery
  and attach actions for an installed or older remote home stay open.
- The [store map](rust-store-coverage.md) sends the first three authority-format
  cases and the seed, enrollment and install-offer families here. The
  [peers map](rust-peers-coverage.md) sends the incoming-device switch, removal
  and uninstall cases here. The setup map also assigns the cross-phase cases
  below. C7 covers receiving a local seed. C10 covers selecting and delivering
  machine-held credentials by installer code. Mac Helper-held keys, SSH
  credential delivery, the member’s incoming-device switch, configured SSH and
  Relay backup, one-time exports, move verification, and release packaging stay open.

## Verification

At 2.3f (scoped forwarding, member rename, unlinking the main, the `box adopt`
format gate), Rust on macOS passes Work Queue 149, removal 24 (the app-owned
Mac last-computer wipe was seen failing once and passed on its rerun), settings 53, two boxes 8,
adding 11, backups 9, compat 10, setup judge 5, SSH adding 25 (with the small
release build) and engine sessions 54. Moves passes 69 with one case red on
main before this row too ("a held move fences prompt, command, and queue writes
after a restart", 2.4's). TypeScript passes Work Queue 146 (3 skips), removal 23 (1 skip),
settings 51 (2 skips), two boxes 5 (2 skips; the multi-megabyte page case
reset its connection once, a peer-stream case), adding 10 (1 skip), moves 66
(4 skips), backups 8 (1 skip), compat 10, setup judge 5 and SSH adding 14 (11
Rust-only skips). WSL 2 passes the five process areas 69 with five
Mac skips, and C41, C42 and C44. Native Windows passes 40 with 34 platform skips,
and C41, C42 and C44. Seen once on native: one adding case failed and passed on
the immediate rerun (11 of 11); the run kept only its summary. Lokum (one CPU,
1 GB) passes adding 11, removal 21 (4 skips), SSH adding 24 (1 skip), two boxes
8, setup judge 5, C41 and C42; compat needs the tagged releases only the PC
runner stages, so C44 counts from WSL there.

After merging main on 2026-11-26 (with the setup lease and maintenance now on
demand), the five process areas pass on macOS: Rust 67 with no skips,
TypeScript 54 with thirteen skips, plus the beta.1 compatibility cases (5 on
each box) and the Rust engine sessions (81). The merge first left three
removal cases red: the main re-offered only a plain removal when maintenance
ran, so a removed member that came back never heard its wipe. The two Mac SSH
Add cases seen failing under heavy load passed at a load near 8.

At the branch tip after merging main on 2026-11-25, the five process areas
(adding, removal, SSH adding, two boxes, setup judge) pass on macOS: Rust 65
with no skips; TypeScript 52 with thirteen skips. Rust SSH cases need a copied
release under 128 MiB, so they run with a build at `opt-level=1`, without debug
information and stripped. The static x86-64 musl build in WSL 2 passes 60 with
five skips; TypeScript there passes 47 with eighteen skips, and a lokum
container capped at one CPU and 1 GB passes the same 60 with five skips. Native
Windows passes 31 with 34 platform skips. Its two re-enrollment cases first
failed: Windows moves every file's change time between Kuvo's starts, so there
retained work is stamped by last write time, and the disposable artifact index
is left out on every platform. The TypeScript box does not run natively (it
cannot fsync there). Seen once:
TypeScript's offline wipe case timed out waiting for the member to learn the
main's removal capability, and passed on the next run. Seen twice on macOS under heavy
load (load average near 20), after the second main merge: the first Rust SSH Add
case once ended with "lost contact … during a change" where removal was
expected, and once with "The SSH command could not complete". It passes in
WSL 2 and on lokum at the same code.

In the five selected process areas through U23 and C25, Rust passes 46 tests
on macOS and TypeScript passes 42 with four Rust-specific skips. An earlier
Rust workspace compile check also passes. The static x86-64 musl build passes
44 in WSL 2 and 44 across the lokum run and a rerun with its discovery fixture
staged. Each lokum container was capped at one CPU and 1 GB. Both Linux
environments skip two Mac cases. The native Windows run after 8.1c passes 27 with nineteen platform skips,
including stopped uninstall when the sign-in task is already absent. The
original TypeScript fake SSH host, alias, WSL 1 refusal and device-revocation
scenarios pass as reference checks.
TypeScript passes 40 with six skips in WSL 2.
The later wipe handover, older Mac Add, and transient SSH checks pass on
macOS. The `kuvo_server` SSH tests also pass, including startup forwarding,
revocation during authentication, and refusing unauthenticated input. The later
WSL 2 run passes 47 Rust cases with three Mac skips and 43 TypeScript cases
with seven skips. The static lokum run repeats the wipe handover successfully.
A new native Windows run passes the earlier
27 cases and verifies invalid input while the target directory is absent.
The [native wipe scenario](../../box/crates/kuvo-box/tests/windows_wipe.rs) covers U7 on Windows:
the resident runs from inside the home, hands the erase to a copy of itself in the receipts
folder and exits. The copy detaches and erases the home, and the reinstall at the same path
deletes the copy. The wipe is refused while the installation's sign-in task is registered.
The Windows PC’s WSL 2 account joined a Rust setup,
acknowledged plain unlink and re-enrolled with fresh keys. Native Windows also
joined, acknowledged unlink and re-enrolled after starting its resident in a
separate foreground SSH session. The native resident launched by Add ended
with the SSH command. The native Windows Add test needs 8.1 for an
unattended resident. Live SSH also verified host key change, refused keys,
Cancel at first trust and retaining an older reservation in WSL 2. A desktop
with a real Noise connection to a Rust member submitted Add. After revocation
during the probe, the attempt failed before an installation directory was
written. These checks used staged executables and isolated homes. Engine and keeper
installation and cross-platform release selection
still need the release path in 7.1 and the native startup owner in 8.1.

### Native Windows conformance skips

The first native run finished with 27 passes and 29 skips. The follow-up
passed 29 and skipped 28 after adding the two Windows file-lock checks
and a new Unix SSH fixture. WSL runs its own Ubuntu resident and covers
the Unix paths.

| Skipped case | Reason and remaining owner |
| --- | --- |
| A removed Unix member wipes on reconnect and retries the sealed completion from a fresh reply identity | The Unix fixture runs the live managed erase. Native service retirement and its managed-wipe proof belong to 8.1. |
| An offline member keeps its data until its configured pre-wipe backup can be verified | The fixture detaches and wipes a Unix home. The native managed-wipe lifecycle belongs to 8.1. The native backup gate still needs proof in 2.3. |
| A removed Unix member completes a pending wipe after the main computer hands over | The native setup can record the revocation. The native target still needs the live wipe and completion proof following 8.1's shutdown work. 2.3 owns that scenario. |
| A live Unix member uninstalls after its main revokes the local desktop | The test starts and stops a Unix resident and tests the same-home teardown. Native stopped uninstall passed. A live native member's revoke-and-uninstall remains a 2.3 proof gap and uses 8.1 for resident shutdown. |
| Uninstall reports the desktop identity failure first and can be retried | The first fixture blocked deletion with Unix mode bits. The follow-up holds the identity open without delete sharing in native Windows and verifies the same priority and retry. Passed. |
| The only computer commits a wipe and erases only its old installation | Native last-computer startup and shutdown belong to 8.1. |
| The last app-owned Mac stops its keeper and clears its identity before erasing its directory | TypeScript uses `launchctl` and the macOS Keychain in this app-owned path. |
| An app-owned Mac member clears its identity after detach and acknowledges the wipe | The TypeScript member's app-owned detachment clears a Mac Keychain item. |
| The installer waits for an authorized wipe before offering reinstall | Native wipe startup and recovery belong to 8.1. |
| A Rust wipe resumes against its detached directory and leaves a replacement alone | This fixture identifies files by Unix device and inode. Native detached-image recovery and startup ownership belong to 8.1. |
| Local discovery recognizes a live keeper and ignores it when startup is removed | The fixture removes a Unix startup entry while the keeper continues. Windows sign-in task discovery belongs to 8.1. |
| A transient addressed SSH Add refuses start, answer and cancel after authenticating | This case uses the TypeScript app-owned Mac's Helper identity and its saved pairings. A native transient route's authenticated refusal still needs a 2.3 proof. |
| SSH Add trusts the selected host, copies the running Rust release and starts an enrolled resident | The selected-transfer fixture provisions the Unix engine. Native signed engine provisioning belongs to 7.2 and an unattended native resident to 8.1. The release-copy and enrollment test remains in 2.3. |
| SSH Add stops sending sign-ins when its paired device is revoked during engine startup | The credential writer uses the Unix/WSL engine. Native versioned engine provisioning is 7.2. A Windows-source-to-WSL relay check remains in 2.3. |
| SSH Add recovers only after a credential writer disconnected by SIGTERM settles | TypeScript's Unix account writer uses a POSIX signal and an inherited file lock. Native Windows has no SSH `SIGTERM` exit in that form. |
| SSH Add recovers only after a credential writer disconnected by 255 settles | The TypeScript scenario keeps a POSIX lock after SSH exits. Native SSH's exit-255 recovery for its own writer needs a 2.3 proof. |
| Stopping SSH Add waits for the credential writer and rolls back the staged engine and keys | The fixture stages the Unix engine. Native pinned provisioning is 7.2. 2.3 still needs the rollback proof with Windows as the source computer. |
| SSH Add rolls back the staged engine and credentials if enrollment fails | The fixture stages the Unix engine. Native pinned provisioning is 7.2. 2.3 still needs the rollback proof with Windows as the source computer. |
| SSH Add keeps its selected checklist and refuses a missing key before writing | The stand-in is a shell script. This rule applies before the destination is changed on any OS. A native-source fixture remains in 2.3. |
| SSH Add asks again before replacing a changed key that Kuvo trusted | The shared shell stand-in cannot run on a native source. Real Windows OpenSSH has been tested as the target. The native-source prompt remains in 2.3. |
| SSH Add explains connection failures and leaves the account and host trust alone | The fixture currently invokes a POSIX SSH stand-in. Native-source failure diagnostics and no-write proof remain in 2.3. |
| Uninstall from a saved SSH address commits a signed wipe and waits for confirmation | This case finishes by starting a Unix target and observing its wipe. Native target startup and shutdown belong to 8.1. The equivalent signed uninstall proof remains in 2.3. |
| Unlink keeps its signed revocation when forgetting the SSH address fails | The first fixture removed Unix directory write permission by mode. The follow-up holds `machines.json` open without delete sharing in native Windows and verifies that signed removal survives, then replays the cleanup after restart. Passed. |
| SSH Add leaves an older account reservation in place | TypeScript's older `.kuvo-code-adding` symlink is a POSIX account marker. WSL uses that marker, while a native Windows target uses an installation folder with its own ACL. |
| SSH Add waits for an active account writer and leaves its reservation alone | The scenario holds TypeScript's POSIX reservation with `lockf` or `flock`. A competing native installation still needs a 2.3 exclusion proof. |
| SSH Add recovery can only replace the reservation shown when asked | The fixture races replacement of the TypeScript POSIX symlink. A native reservation's equivalent rejection of stale consent needs a 2.3 proof. |
| SSH Add reports that it cannot prepare an invalid account lock | The invalid TypeScript lock in this case is a Unix symlink. A native ACL or lock creation error and its diagnostic need a 2.3 proof. |
| SSH Add keeps older Mac data in place and asks that Mac to update | The remote markers identify a former Mac app. The refusal is proven from a Unix source and still needs proof from native Windows in 2.3. |
| SSH Add preserves an independent installation that appeared after the probe | The current fixture holds a POSIX remote command. The same race against a native target remains in 2.3. |
| A failed SSH Add leaves a previously uninstalled computer's credentials and settings in place | The new follow-up case aborts a POSIX remote join. The equivalent native Windows source-and-target proof remains in 2.3. |

### Cross-version checks

| Earlier mixed-only check | Status |
| --- | --- |
| Installer-code enrollment and cancellation in both TypeScript-beta and Rust directions | dropped: TS-beta interop (user 11-23) |
| TypeScript-beta and Rust unlink delivery and cross-binary re-enrollment | dropped: TS-beta interop (user 11-23) |
| Live SSH Add between TypeScript beta and Rust in both directions | dropped: TS-beta interop (user 11-23) |

Released Macs 0.5–0.7.2 and 0.8.0-beta.1 remain in scope. The TypeScript
conformance oracle uses its own residents. Rust live checks use Rust residents.
The tagged 0.7.2 machine retains its settings and identity on both binaries.
The beta.1 fixture retains that behavior on TypeScript. Rust's case stalls
when it waits for the updated beta.1 peers mail. Receiving that released
mail belongs to 7.3. Earlier released Macs still need adding and removal proof.

The current TypeScript beta golden home has a scoped setup check on both boxes.
It verifies the layout, setup and computer identity, signed removal records and
retained-work baselines. The full golden check reaches a missing Work Queue item
route on Rust, owned by 5.2.

The differential runner compared stopped TypeScript homes without a file
allowlist. Installer validation refusals and unlink receipt replay, including
a conflicting request, gave equal answers. The positive code issuance differed
in its random bearer token and expiry. Both boxes returned the expected code
scope and saved the invitation under the token hash in C2. The complete home
inventories still differed. The refusal, issuance, and unlink replay runs had
63, 66, and 61 differing leaves respectively. These include startup service
files and compatibility projections. The issuance run also differed in the
invitation hash entries and the TypeScript `run/link.needed` marker.
The discovery differential agrees on both replies and has 60 differing leaves.
The missing-release SSH differential agrees on both replies and has 60 differing
leaves. The credential checklist and two selection refusals agree with 62 home
differences. The differing paths all have verdicts in the inventory table. The Add page and
submission also agreed when a stopped home had saved links but no machine list.
That run had 60 differing leaves, all already in the inventory table.
After merging `12a4054f9`, the same SSH run agreed on both replies and had
54 differing leaves. Every one already has a verdict in the inventory table.
After the pending-wipe projection, the same SSH run again agreed on both replies
and had 52 differing leaves, all already listed in the inventory table.
The run after live Unix uninstall agreed on every reply and had 55 differing
leaves. The three additional paths were the Insights database and its two
journal files, already listed under 5.4 below.
The run after SSH reservation recovery agreed on both replies. Its 52
differing leaves were the same paths observed after the pending-wipe projection.
The differential repeated after the wipe handover and the next TypeScript build.
Its replies again agreed, and all 52 differing home paths already had verdicts.
The same stopped-home run after guarded SSH credential copying agreed on the
replies. Of its 46 differing home paths, 45 were already listed and the new
engine glance checkpoint now has a verdict below.
After merging the pinned-engine probe fix, the same run agreed on the replies
and had 49 differing paths. The three additional paths are the Insights
database and its two journal files, already listed under 5.4.
After the managed-wipe backup checks, the same replies agreed and the pass
found 50 differing paths. The extra path was an atomic-write draft from the
Rust resident during differential shutdown.

Re-enrollment after a TypeScript member's unlink originally failed against
either main. The released baseline hashed the inode and change time for
`agents/usage/settings.json`. The Usage worker rewrote that file when the
member became standalone. U2 now waits for the rewrite and re-enrolls the same
computer with fresh keys. The TypeScript fix retains the previous baseline
format and adds a companion that compares Usage separately from retained work.
Older TypeScript baselines without the companion still take the historical
path. The Rust applicant validates the usage digest and checks other retained
files with the store's native file stamps and a read-only SQLite snapshot.
The Linux test exposed a second TypeScript problem. Bun needed the SQLite URI
open flag to read a closed WAL database in immutable mode. Without it, unlink
discarded the re-enrollment baseline. U2 failed on unmodified TypeScript under
WSL and passed after enabling the flag. Saved work using relocated paths remains
open.

The Rust setup actor owns invitation saves, roster changes and unlink delivery.
The relay adapter authenticates installer packets on the existing connection,
and the applicant owns a short-lived socket plus the home writer lock. A
compare under the shared link lock protects against an intervening TypeScript
write. Layout 23 recovery commitments and the membership change share one
durable write. Unlink completion saves its acknowledgment and delivery status
in the same write before replying. The installer currently requires a stopped
resident to take over its home and conservatively refuses work it cannot
classify. Startup runs the move opener. Applicant enrollment uses the store's
layout gate after code validation so a bad code leaves the home untouched and an
older layout is kept for the move.

## Structural differences

- **Connect keeps its tries in memory.** TypeScript leaves each Connect in
  `run/reach-again.json` because its SSH `route` command runs in a process of
  its own, apart from the link that sends the ask. In Rust, `route` relays to
  the running resident's own dispatcher, so the resident holds the tries
  (20 seconds each) and nothing else reads the file. A row shows the computer
  as connecting, and the peer is asked for its agents, exactly as in TypeScript.
- **A main doesn't take forwarded computer changes.** TypeScript members send
  a rename or removal to their main as a forwarded act. No released box (0.5 to
  0.7.2, beta.1) is in a setup to send one, and later TypeScript betas never
  share a setup with Rust, so Rust members reach the main through the setup's
  own messages instead.
- **Device removals and handovers reach the main through the setup's own
  messages.** TypeScript members send a paired device's device removal or
  handover as a scoped act with its grant. Rust members send each as a setup
  message carrying the device as its submitter (`device-save`,
  `handover-request`), and the main checks the device again before it commits. Mixed TypeScript and Rust setups don't exist, so no
  box needs the other form. A device removal or handover has no per-operation
  ledger: a repeated removal changes nothing, and a handover names its epoch.
- **A row offers Unlink and wipe, never Uninstall alone.** TypeScript offers
  Uninstall over SSH in a setup that isn't checkpointed. Rust's uninstall runs
  only as a signed wipe, so its row offers it only in a checkpointed setup,
  which every setup Rust starts is. TypeScript's legacy remote uninstall (an SSH
  probe, the account reservation and its shell uninstall script, for a computer
  in the old Mac-era link) has no Rust counterpart: an older computer is first
  brought up to date over SSH (7.2, 7.3), and a current one is removed by the
  signed wipe (U22, C40).

## Routes not served

Each has no caller that can reach a Rust box.

- **`POST computers/add/merge-code`, `GET` and `POST setup/merge`.** The app
  never offered merging setups: its unused client methods are gone, and the
  TypeScript box only serves the routes (none of its own flows asks for them,
  apart from a member passing a client's merge-code request to its main). The
  Rust installer reads a code with no merge part, and the Work Queue number
  reservations a merge would take go with it.
- **`POST computers/:key/update`, keep-up rounds and `run/keep-up.json`.**
  TypeScript offers Update only through `keepingUp`, which it skips whenever
  the box follows a setup, and every Rust box does. Its rounds skip every
  computer that says `kuvo` in its report, which every setup member does
  (Rust always, TypeScript since its fleet updater, after beta.1). Neither
  released Mac (v0.7.2, v0.8.0-beta.1) asks a machine for this route: they keep
  their machines up over SSH from their own side, as a Rust main does (updates
  U25 and U73).
- **Prepared removals: `POST computers/:key/removal-plan` and the `prepare`,
  `retryPreparation`, `supersedes` and `resolve: "cancel"` removal fields.** The
  app's Remove sends `{}` to `unlink` or `unlink-and-wipe`
  (`gpui/kuvo_box/src/areas.rs:1159`), and no view previews a removal plan or
  asks for an export first. Rust refuses a prepared removal ("Wipe preparation is
  unavailable."). The export and move-before-wipe cases (setup-handover-export,
  setup-handover-wipe) have no caller in 2.3; any part 2.4 or 2.5 keeps stays
  with them. A lost disk (`resolve: "lost"`) is served (U14, U28).
- **`POST computers/:key/setup` (Set Up Again), deferred.** TypeScript offers it
  for a machine it set up over SSH whose report has no `kuvo`, so in a setup only
  for a member never heard from or down. It copies the files again, restarts the
  box and joins with the same key. A Rust computer repairs itself through its
  keeper (rows 7.3 and 8.1), and Rust's SSH install and enrollment refuse an
  account that has Kuvo Code already, so a second repair over SSH would need a
  remote path of its own. The row leaves it out, so no action leads nowhere: a
  member that's down still offers Remove, and Unlink and wipe once its address
  is saved (C40).

## Scoped forwarding (`data.scoped-forward`)

The desktop app reaches every computer but its own over the relay as a paired
device (`gpui/kuvo_box/src/boxes.rs`). A change to a record another computer
keeps goes on to its keeper with the device's grant: the setup, the device
(`{kind: "paired", key, pairing}`) and an operation id (the client's
`x-kuvo-operation`, else the act's own id). The keeper checks the device's
pairing, decides once for each operation and keeps the decision in
`run/owned-data/mutations/<sha256(["scoped-forward", setup, operation])>.json`,
so a retry is answered the same, even after the device lost access. A member
sending for a revoked device sends only a replay. Every Rust box says
`data.scoped-forward`; there is no test switch.

The ledger is one module, `kuvo_peers` `forward_ledger.rs`, used by the Work
Queue (`kuvo_work` `queue/forward/scoped.rs`), the archive owner write and the
setup's forwarded unlink. Its `forward.kind` follows the record's owner as the
move's check reads it (`moves/forward_evidence.rs` now shares that rule).

- **Queue items** (C41): the member's grant and pin, the keeper's admission and
  ledger. C41 also proves a decision begun and never finished (answered "The
  owner has claimed this operation", as TypeScript's forwarded decisions do: they
  settle no orphan), two devices sending one operation at once (one is bound,
  the other refused; the pin now holds a lock as TypeScript's does), and a
  device revoked before its keeper decides (kept as refused).
- **Archived conversations** (C42): a paired device's Unarchive or Delete of
  another computer's archived conversation goes on with its grant. It was
  refused before ("Open this record on …").
- **Unlink** (C43): the main keeps a paired device's forwarded unlink in the
  ledger (`forwardedPrimaryDecisions`, ref `membershipAndAccess`), answers a
  retry from it and keeps a revoked device's unlink as refused.
- **Devices and handover** go through the setup's own messages, not scoped acts
  (see "Structural differences"). Each carries the device as its submitter, and
  the main checks it again before it commits. A rename is made only where the
  names are kept (the main): a member offers none (C37), so it sends none.
- Owner writes Rust doesn't forward at all (time zone, starred models,
  personalities, session queue, wake-ups, group settings) belong to their own
  rows; label edits go through the setup's shared saves (5.2).

## Home inventory verdicts

The six differential runs compared the full stopped-home inventories
with the existing normalization. The runs differed on 59 distinct paths in
total. Every path is listed below. An owner row means a live reader or writer
exists. The directory entries are included with the respective files.

| Paths | Verdict and evidence |
| --- | --- |
| `run/link.json` | **2.3** owns the invitation entries. The code's random bearer token changes the hash used as the entry key. C2 checks that the hash, expiry and scope agree with the reply. **2.1** owns the remaining empty `left`, `macMoved`, `macPeers`, `removalRevisions`, `removed` and `removedHere` compatibility projections. `setup/membership.ts` and the Rust setup actor write these from the accepted roster. |
| `run/setup-card.json` | **2.3, 5.2.** The SSH probe in `add/scripts.ts` and the local reader in `setup/judge.ts` consume the card. The `used` and item-count fields depend on the work inventory and queue. |
| `run/wipe-preparation` | **2.3, 2.5.** `setup/before-wipe.ts` stores durable preparation and export state here. |
| `run/.kuvo-write-*` | **1.2.** The stopped snapshot caught the temporary sibling used by `kuvo_store::files` before atomic publication. Readers use the published filename. The layout classifier ignores this draft name when inspecting remnants of an interrupted write. |
| `run/link.needed` | **7.1.** `box/src/keeper/kuvo-start` uses it to start the link. The agents' fence and browser also check the marker. |
| `run/link.version` | **Identical encoding.** Both write a plain build identifier. The identifier reflects the executable. Keeper version selection is **7.1**. |
| `run/route/ssh` | **1.4.** `server/ssh-pipe.ts` selects the TypeScript local SSH endpoint. |
| `run/agents.json` | **2.2.** The peer directory consumes the kept local agent announcement. |
| `run/moves`, `run/outbox`, `run/outbox/sending` | **2.4.** The move worker and `letters/outbox.ts` read the journals and pending letters. |
| `config`, `config/opencode`, `config/opencode/plugins`, `config/opencode/plugins/kuvo-defaults.js` | **3.1.** `engine/defaults.ts` supplies the startup layer and generated plugin. |
| `run/lists/sessions.json`, `run/queues-scanned.json` | **3.2.** Session-list writers and `engine/queue.ts` keep the projection and scan cursor. Port and timestamps can vary, while missing records and stable fields still count. |
| `run/glance-source.json` | **3.2.** `kuvo_engine/src/asks.rs` checkpoints the engine asks source. TypeScript's corresponding glance state is in `run/glance/asks.json`. |
| `agents` | **4.1.** `agents/main.ts` initializes the bridge's local home. |
| `bots`, `wakes`, `run/bots-seen`, `run/glance`, `run/glance/asks.json`, `run/notices`, `run/notices/teller`, `run/work`, `run/work/background.json`, `run/work/told.json` | **5.1.** Bot discovery, wake-up scheduling, the glance writer and notice replay use these. `bots/seen.ts`, `work/background.ts` and `notices/told.ts` read the cursors or kept state. |
| `run/github-sign-in`, `run/work-queue`, `run/work-queue/forward` | **5.2.** Queue forwarding and service startup use the saved queue state and sign-in staging. **2.3** uses the forward spool for installer and SSH requests. C11 verifies hash-only installer forwarding. C9 verifies a repeated SSH request within the live main's retry window. Recovery from a main restart still needs durable SSH action receipts. |
| `chats` | **5.3.** The shared chats store uses the home directory named in `link/home.ts`. |
| `agents/limits.json`, `agents/usage`, `agents/usage/claude-files`, `agents/usage/codex-files`, `agents/usage/grok-files`, `agents/usage/insights.sqlite`, `agents/usage/insights.sqlite-shm`, `agents/usage/insights.sqlite-wal`, `agents/usage/settings.json`, `agents/usage/usage.json`, `run/usage-attribution.json` | **5.4.** The usage worker writes the scans, settings, Insights database and attribution. `agents/box-services.ts` reads attribution. SQLite journal presence and stable settings still count. Enrollment's use of the settings scope is **2.3**. |
| `artifacts`, `artifacts/citations-v1.json`, `artifacts/copies`, `artifacts/index-v1.sqlite`, `artifacts/key`, `artifacts/log`, `library`, `library/backfill.json`, `box/marketplace`, `box/marketplace/mcp-relay-v1.json` | **5.5.** The artifact store, library backfill and Marketplace relay consume these. The index and kept records belong to their own services. |
| `box`, `box/approval.json`, `run/fence`, `run/fence/agents.md` | **6.1.** Startup materializes approval and sandbox defaults, and `fence/state.ts` projects the sandbox note. |
| `run/socket.key`, `run/ssh-for`, `run/vault.sock` | **1.4, 6.2.** `kuvo_server/src/ssh.rs` uses the rendezvous key. The TypeScript browser and shared setup client also read it. `link/home.ts` and the fence name the per-session SSH credentials and vault broker paths. |

The stopped-uninstall command also returned matching `--check`, uninstall and
replay JSON after replacing the scratch absolute paths. The six remaining
entries and file hashes matched. The last-computer wipe fixture removes the
home on both binaries and leaves the same receipt format and sibling file.
The installer status differential resumed a detached legacy receipt and
matched the reply, retained home paths, file modes and versioned completion
receipt after the Rust writer was corrected.

No path in these inventories was declared unread. The source search covered the
box, Rust crates and desktop. The [move's machine differential](rust-move-coverage.md#verdicts-for-the-machine-differentials)
covers the same startup consumers with older fixtures.

## TypeScript scenarios

This map lists 194 reference cases, including expanded parameterized cases. None lists 2.3 as an owner any more: 93 are closed for every row (covered, or with a written reason: a structural difference, no caller, or not ported), and the other 101 name only the later rows that still owe a part. Each row says what 2.3's part was.

### computers-add

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [addressed SSH cannot start, answer, or cancel an Add in its transient process](../../box/bridge-tests/computers-add.test.js#L14) | C27 proves all three authenticated refusals through `route-to` and keeps normal requests on the resident path. Rust observes the existing 80-second startup window before it can authenticate a transient request. | — |
| [a Darwin fixture keeper with an empty environment reaches only its fake launchctl](../../box/bridge-tests/computers-add.test.js#L30) | Keeper launchctl isolation belongs to the keeper and Helper. | 7.1, 6.2 |
| [a box says whether it adds computers, and suggests the hosts in ~/.ssh/config that aren't patterns](../../box/bridge-tests/computers-add.test.js#L47) | C9 and C13 verify availability with an installed release, its absence, the main’s forwarded page and ordered SSH suggestions. | — |
| [adding a computer: the box shows a host key it doesn't know, and on Trust copies itself there, starts it and signs it in](../../box/bridge-tests/computers-add.test.js#L60) | C9 checks first-use trust, binary copy, selected sign-ins and settings, signed enrollment and the saved SSH address. C36 verifies the pinned engine over live Windows OpenSSH into WSL. A Linux or WSL 2 computer is installed from the running signed release by its own installer (`install-linux hold`, then `new` after enrollment), with the shell keeper and its crontab line or Windows sign-in task; [the Linux scenario](../../protocol/conformance/ssh-adding.test.mjs) restarts it by that entry. | — |
| [adding a Windows PC with only WSL 1 tells you how to get WSL 2 before copying Kuvo Code](../../box/bridge-tests/computers-add.test.js#L173) | C9 proves the refusal verbatim and that the WSL 1 account is untouched. | — |
| [the same computer under another address is the one already here, not a second one](../../box/bridge-tests/computers-add.test.js#L211) | C9 checks the known reply, preserved membership and saved alias. | — |
| [a host that can't be reached, one that refuses your keys, and one whose key changed are each said in words, and nothing is trusted](../../box/bridge-tests/computers-add.test.js#L224) | C12 verifies unreachable hosts, keys changed in the account’s known hosts and a failed sign-in after explicit trust. | — |
| [a host key that changed from the one you trusted here is asked about again; Cancel leaves everything as it was](../../box/bridge-tests/computers-add.test.js#L261) | C28 proves the changed trust question, Cancel, stale consent and fresh approval. Resuming the installed computer’s separate setup action is Set Up Again, left out (see "Routes not served"). | — |
| [setting a computer up again finds its files in place and leaves its running engine alone](../../box/bridge-tests/computers-add.test.js#L289) | No caller: Set Up Again is left out (see "Routes not served"). | — |
| [a machine whose Kuvo is older is brought up to date by this box whatever is at work there, its running engine left alone; Try Again only once it couldn't be reached for days](../../box/bridge-tests/computers-add.test.js#L302) | No caller in 2.3: Update over SSH is left out (see "Routes not served"). Bringing older machines up to date is 7.2's. | 7.2 |
| [a machine heard from that never says its version (a box from before they said it) updates in a moment, before any look over SSH, with nothing to press; a look that finds it as new clears it](../../box/bridge-tests/computers-add.test.js#L360) | No caller in 2.3: Update is left out (see "Routes not served"). | 7.2 |
| [a machine whose address doesn't answer (a home network's while you're away) is reached at another it tells its Mac, its key checked as the one known; with none, it's said in words with Try Again](../../box/bridge-tests/computers-add.test.js#L397) | No caller in 2.3: reaching a machine at its other addresses serves Update and Set Up Again, both left out (see "Routes not served"). | 7.2 |
| [a machine says where else its Macs may reach it: its tailnet's address first, then its name, never a loopback or link-local one](../../box/bridge-tests/computers-add.test.js#L439) | No caller in 2.3: the addresses serve Update and Set Up Again over SSH, both left out. | 2.2 |
| [once this Mac has moved from the old app, the old app opening again stops nothing: it's told it was replaced, and machines are still kept up to date](../../box/bridge-tests/computers-add.test.js#L445) | Open | 2.6, 7.2 |
| [a phone's Add a Machine (the old Mac app's `POST kuvo/machines`) is this box's own add, waited for; what it must ask you is asked on the Mac](../../box/src/link/mac/own-machines.ts#L202) | The old fixture is in the parent of `1336dc3cc`. The released route still needs proof. | 7.3 |
| [uninstalling while it's being set up waits for the start under way, then nothing runs there and nothing starts it again (#603)](../../box/bridge-tests/computers-add.test.js#L472) | Legacy remote uninstall (see "Structural differences"): the remote start and its Uninstall are TypeScript's SSH script; a Rust member stops itself as it erases (U18, U22). Set Up Again is left out too. | — |
| [a Mac with earlier Kuvo Code data must update before being added and keeps its data](../../box/bridge-tests/computers-add.test.js#L544) | C26 proves the Add refusal and preserves the older files. Moving the older data when the Mac updates belongs to 2.6. | 2.6 |
| [a Mac that's a machine's box already, with earlier Kuvo Code data beside it, is added and set up again as before; that data is left as it is](../../box/bridge-tests/computers-add.test.js#L562) | C9 verifies a known member’s SSH alias while leaving separate earlier app work untouched. Setting it up again is left out (see "Routes not served"); moving the earlier data is 2.6's. | 2.6 |
| [a Mac with an existing app folder is added without copying sign-ins or keys](../../box/bridge-tests/computers-add.test.js#L583) | 2.3's part: C26 refuses a Mac with earlier app data before copying anything, and C32 never seeds a computer that had Kuvo Code. The app-folder Mac box isn't ported (rust-box.md §5); the move is 2.6's. | 2.6 |
| [a computer set up again with keys made anew keeps its independently paired app](../../box/bridge-tests/computers-add.test.js#L597) | No caller: Set Up Again is left out (see "Routes not served"). | — |
| [an add that fails, or is stopped, after Kuvo Code started on a computer that had nothing leaves nothing running there and no key behind](../../box/bridge-tests/computers-add.test.js#L629) | C31 checks the two paths after the newly staged engine starts, with synthetic credentials on a scratch target. The original reference bridge case passes separately. | — |
| [an add stopped while its accounts are being copied, on a computer that had nothing, is taken off there again](../../box/bridge-tests/computers-add.test.js#L655) | C31 holds a credential write while Stop is handled. The writer settles before cleanup, the engine stops, database sign-ins and keys are erased, and the stopped try disappears. | — |
| [a computer that had Kuvo Code before (uninstalled there, its sign-ins kept) is never seeded, and a failed add leaves what it keeps](../../box/bridge-tests/computers-add.test.js#L669) | C32 and the original TypeScript bridge case verify that a failed join leaves the uninstalled computer's settings, keys and previous sign-ins in place. | — |
| [a phone's Remove, Uninstall and Forget (the old Mac app's `kuvo/machines/<id>` and `kuvo/hosts/<id>`) are this box's own](../../box/bridge-tests/computers-add.test.js#L697) | Not ported: the old Mac app's `kuvo/machines` and `kuvo/hosts` routes (rust-box.md §5), and Set Up Again is left out. | — |
| [a member of a setup, and a request that can't stay, are told where to add from](../../box/bridge-tests/computers-add.test.js#L751) | C27 proves the one-shot refusal ("Ask this through Kuvo running on this computer…") and C9 a member's Add going to its main. The old app's `kuvo/machines` and "Quit the old Kuvo Code app" belong to the Swift Mac front, not ported (rust-box.md §5). | — |
| [a missing or unreadable list of machines isn't overwritten when this box still keeps machines' links (#753)](../../box/bridge-tests/computers-add.test.js#L773) | C14 verifies the Add page and submission, preserves the list, and never runs SSH. The released machines route stays with 7.3. | 7.3 |
| [an account enrolled after the probe keeps its data when the second setup is refused](../../box/bridge-tests/computers-add-recovery.test.js#L12) | C24 and the original TypeScript scenario preserve the independent link and key after the second attempt reaches enrollment. | — |
| [a second SSH add cannot install or seed an account reserved by the first](../../box/bridge-tests/computers-add-recovery.test.js#L35) | C21 and real OpenSSH into WSL verify exclusion before copying files. C30 shows a second address can't seed while the first writer holds the account. The closing uninstall is TypeScript's legacy remote uninstall (see "Structural differences"). | — |
| [a saved offline computer reconnects over SSH after its Mac rotates keys](../../box/src/link/add/flow.ts#L149) | No caller: the fixture went in `1336dc3cc`, and the other-address reach it used serves Update and Set Up Again, both left out. Mac key rotation is 6.2's. | 6.2 |
| [a credential write interrupted by SSH SIGTERM stops Add and recovery waits for the remote writer](../../box/bridge-tests/computers-add-recovery.test.js#L72) | C30 runs a real Rust credential writer under the POSIX account lock. Losing SSH leaves the marker and blocks the alias until the writer ends. The TypeScript reference passes separately. | — |
| [a credential write interrupted by SSH 255 stops Add and recovery waits for the remote writer](../../box/bridge-tests/computers-add-recovery.test.js#L72) | C30 checks the same failure by exit status. It refuses a different choice, then enrolls on the original choice after the writer ends. The TypeScript reference passes separately. | — |
| [a failed final release is reported and an abandoned reservation can be cleared explicitly](../../box/bridge-tests/computers-add-recovery.test.js#L127) | C21 verifies failure after the address has been saved, preserving the committed computer and marker. The current resident keeps the same peer through cancellation and recovery. | — |
| [a recovery answer only clears the reservation shown to the user](../../box/bridge-tests/computers-add-recovery.test.js#L170) | C22 verifies the exact marker and question, including a real OpenSSH connection to WSL. | — |
| [an old reservation is kept and Add explains how to clear it after a restart](../../box/bridge-tests/computers-add-recovery.test.js#L189) | C20 and real OpenSSH into WSL 2 verify that Add leaves the older marker in place, keeps membership separate and tells the user how to clear the marker. | — |
| [SSH uninstall cannot probe ownership while Add holds the account](../../box/bridge-tests/computers-add-recovery.test.js#L199) | Legacy remote uninstall (see "Structural differences"): Rust never probes or reserves the account to uninstall. C25 proves an Add in flight can't restore a computer removed meanwhile. | — |
| [SSH Add is blocked from the time uninstall probes ownership through deletion](../../box/bridge-tests/computers-add-recovery.test.js#L225) | Legacy remote uninstall (see "Structural differences"): the member erases itself under its own wipe lock (U8, U10), with no SSH reservation to hold. | — |
| [a reservation creation error says the account couldn't be prepared and logs the SSH detail](../../box/bridge-tests/computers-add-recovery.test.js#L259) | C23 verifies the reply, separate SSH diagnostic and absence of a new marker. | — |
| [an alias Add honours only its original pairing and cannot restore a key removed during the Add](../../box/bridge-tests/computers-add-recovery.test.js#L298) | C25 verifies that an in-flight alias cannot restore a revoked key or restore its address. The live Noise check revokes the submitting grant during the probe. C21 re-enrolls the same account with fresh keys after unlink. | — |
| [uninstall revokes the computer even when its desktop identity folder cleanup fails](../../box/bridge-tests/computers-add-recovery.test.js#L335) | Legacy remote uninstall (see "Structural differences"): U22 revokes before any cleanup, and U11 covers the local identity failure and retry. | — |
| [uninstall logs a link-write failure without putting the local path in its result](../../box/bridge-tests/computers-add-recovery.test.js#L369) | Legacy remote uninstall (see "Structural differences"): U23 covers a failed address-list write after the signed revocation, with the saved proof in the reply. | — |
| [uninstall revokes access before SSH cleanup and reports a lost reply without its diagnostic](../../box/bridge-tests/computers-add-recovery.test.js#L392) | Legacy remote uninstall (see "Structural differences"): U22 commits the revocation first and waits for the member's signed completion; there is no SSH reply to lose. | — |
| [a revoked Add stops sending credentials after checking](../../box/bridge-tests/computers-add-recovery.test.js#L423) | The live paired-device scenario revokes the exact grant during the probe and verifies the reference refusal before any release or credential can be copied. C29 covers the same guard during startup. | — |
| [a revoked Add stops sending credentials after starting](../../box/bridge-tests/computers-add-recovery.test.js#L423) | C29 revokes the actual Noise pairing while the staged engine waits to become ready, then verifies that no sign-in arrives and the key is erased. The reference passes its startup revocation test. | — |
| [SSH uninstall leaves membership intact when the remote pre-wipe backup fails](../../box/bridge-tests/computers-add-recovery.test.js#L459) | Legacy remote uninstall (see "Structural differences"): U20: the revoked member keeps its data until its configured backup is verified. | — |
| [SSH uninstall stops if the refreshed peer list drops the target during the probe](../../box/bridge-tests/computers-add-recovery.test.js#L476) | Legacy remote uninstall (see "Structural differences"): there is no probe; the peer list is the signed roster (C25). | — |
| [Stop after committed revocation retains the unconfirmed SSH cleanup and local instructions](../../box/bridge-tests/computers-add-recovery.test.js#L506) | Legacy remote uninstall (see "Structural differences"): U22: Stop after the commit leaves the attempt active, and a lost disk closes it unconfirmed. | — |
| [a stopped Darwin machine starts through its existing launch job](../../box/bridge-tests/computers-add-darwin.test.js#L90) | No caller in 2.3: starting a stopped machine over SSH is Set Up Again, left out (see "Routes not served"). Its launch job is 6.2's. | 6.2 |
| [a stopped Darwin machine reports a refused legacy launch job](../../box/bridge-tests/computers-add-darwin.test.js#L112) | No caller in 2.3: Set Up Again is left out. The legacy launch job is 6.2's. | 6.2 |
| [an adopted Darwin reinstall reports failure while the bridge returns 503](../../box/bridge-tests/computers-add-darwin.test.js#L135) | No caller in 2.3: a reinstall over SSH is Set Up Again, left out. Release startup is 7.1's. | 7.1 |
| [a Darwin keeper finishes an interrupted fresh install when both services answer](../../box/bridge-tests/computers-add-darwin.test.js#L166) | Open | 6.2, 7.1 |
| [a Linux primary starts fresh, enrolls over SSH and pairs devices](../../box/bridge-tests/computers-add-enrollment.test.js#L18) | C9 runs fresh enrollment and member forwarding from a Linux binary. This path still needs device pairing, follow-up reinstall and release startup coverage. 2.3's part: device pairing on a Linux computer is proven by C41–C43 in WSL 2 and on lokum; a follow-up reinstall is Set Up Again (left out). | 7.1 |

### install

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [status on a new computer: the pack checked and unpacked, the release's engine fetched once and checked, and the verdict `fresh`](../../box/bridge-tests/install.test.js#L124) | Open | 7.1 |
| [the installer offers reinstall only after the last setup wipe](../../box/bridge-tests/install.test.js#L148) | U7 and U10 verify the installer status gate, recovering a detached wipe, and consuming the offer after enrollment. The standalone release installer’s start after reinstall belongs to 7.2. | 7.2 |
| [a stopped Mac's authorized last wipe finishes without its helper](../../box/bridge-tests/install.test.js#L204) | U25 verifies the same failure and stopped retry with both boxes, including the reinstall receipt. The older Helper's headless layout 21 key access remains in 6.2. | 6.2 |
| [the last app-owned wipe verifies preparation and leaves a completion receipt outside App Support data](../../box/bridge-tests/install.test.js#L267) | U19 verifies app approval and the external completion receipt. U26 verifies the readback of a configured disk backup after keeper stop, the retained app data if it fails, and installer recovery. The explicit prepared-export gate and its generation checks remain open. The explicit prepared-export gate has no caller (see "Routes not served"). | 2.5 |
| [two installers at once on a new computer each get their answer: neither takes the other's unpacking or download away](../../box/bridge-tests/install.test.js#L361) | Open | 7.1 |
| [an engine named as a file is only ever a test's: without a test's say-so the release is refused as damaged, and no engine is taken](../../box/bridge-tests/install.test.js#L379) | Open | 7.1 |
| [a damaged copy is refused in words before anything of it runs: a pack that isn't what boxes.json says, an engine that isn't what the release says](../../box/bridge-tests/install.test.js#L387) | Open | 7.1 |
| [beside a box that's here already, nothing is made, and the engine the installer fetched goes once that box has it itself](../../box/bridge-tests/install.test.js#L418) | Open | 7.1 |
| [an existing box updates through its fleet instead of the install command](../../box/bridge-tests/install.test.js#L442) | Open | 7.2 |
| [a computer whose box has another engine than the release's is still told how it stands, offline: asking never waits on a download](../../box/bridge-tests/install.test.js#L451) | Open | 7.1 |
| [new on a Mac: this Mac's own box made in its home from the release and its engine, started by Kuvo Helper, the installer's staging gone](../../box/bridge-tests/install.test.js#L468) | Open | 6.2, 7.1 |
| [a Mac's install cut short is made again: what a making left, and a box made whose helper never got its launch agent](../../box/bridge-tests/install.test.js#L505) | Open | 6.2, 7.1 |
| [a Mac that holds an earlier Kuvo Code's sessions gets no new box beside them: they move instead](../../box/bridge-tests/install.test.js#L564) | Open | 2.6 |
| [install move progress stays in order when rehome is delayed between finishing and settling](../../box/bridge-tests/install.test.js#L594) | Open | 2.6 |
| [an earlier Kuvo Code's chats and settings move with `kuvo-install move`: each step said in the box's own words, its helper started, and the app's own folder as it was](../../box/bridge-tests/install.test.js#L645) | Open | 2.6 |
| [a move launchd wouldn't start: opening Kuvo again starts it with `new](../../box/bridge-tests/install.test.js#L700) | Open | 2.6, 6.2 |
| [a moved Mac whose saved sign-ins are still owed opens and updates without the move or the Keychain: they wait for you, and only you start them](../../box/bridge-tests/install.test.js#L725) | Open | 2.6, 6.2 |
| [a Mac that's one of your machines too is told so in words by the installer, and nothing is moved or stopped](../../box/bridge-tests/install.test.js#L750) | C19 verifies status, its explanation, and both installations retained. The explicit move refusal stays with 2.6. | 2.6 |
| [on Linux there's nothing to move: said, and nothing made](../../box/bridge-tests/install.test.js#L766) | Open | 2.6 |
| [a copy of the app never judges or installs for the real one, and is refused before anything is written: Kuvo Code's own ID goes with ~/.kuvo-code alone](../../box/bridge-tests/install.test.js#L774) | Open | 6.2, 7.1 |
| [the real home is told however it's written: on a Mac's disk a name in other letters' case is the same folder, there or not yet](../../box/bridge-tests/install.test.js#L793) | Open | 6.2, 7.1 |
| [new on Linux: a machine's box in ~/.kuvo-code, its files and engine in place and started as a computer that's added is; one cut short is made again](../../box/bridge-tests/install.test.js#L810) | 2.3's part: C19 detects a Linux start script and an interrupted making. Making the box is 7.1's. | 7.1 |
| [on Linux nothing is made or set aside under something that still runs in the folder](../../box/bridge-tests/install.test.js#L875) | Open | 7.1 |
| [on Linux a start that fails after its keeper wrote keys and a link is still not a box: `new` is what to run, and it's made again whole](../../box/bridge-tests/install.test.js#L901) | Open | 7.1 |

### installer-enrollment

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a lost merge answer keeps one accepted roster and resumes with both old Work Queues](../../box/bridge-tests/installer-enrollment.test.js#L142) | No caller: the app never offered merging setups (see "Routes not served"). | — |
| [ordinary enrollment leaves a used independent setup alone](../../box/bridge-tests/installer-enrollment.test.js#L304) | C34 checks both deployed admission commands and preservation of the original setup, keys and saved session. Inventory parity for former layouts remains in the move row. | 2.6 |
| [a whole setup comes over while one member is unreachable](../../box/bridge-tests/installer-enrollment.test.js#L330) | No caller: the app never offered merging setups (see "Routes not served"). | — |
| [a prepared merge can resume with a new code before destination acceptance](../../box/bridge-tests/installer-enrollment.test.js#L415) | No caller: the app never offered merging setups (see "Routes not served"). | — |
| [a sleeping computer follows both accepted mergers when it returns](../../box/bridge-tests/installer-enrollment.test.js#L452) | No caller: the app never offered merging setups (see "Routes not served"). | — |
| [a merge reserves Work Queue numbers through the relay lease](../../box/bridge-tests/installer-enrollment.test.js#L494) | No caller: the app never offered merging setups (see "Routes not served"). | — |
| [installer retries a saved join after a lost answer and rejects code reuse by a different computer](../../box/bridge-tests/installer-enrollment.test.js#L538) | C2 covers plain enrollment retries and single-use binding. C10 covers frozen consent and a lost acknowledgement after credential import. C11 covers hash-only forwarding and a lost reply from the main. Its fleet branch is Set Up Again (left out), and the joiner's Mac `peers` document is the Mac-box link (not ported). | — |
| [a computer enrolled by installer code receives a verified backup over Relay](../../box/bridge-tests/installer-enrollment.test.js#L919) | 2.3's part: C10 enrolls by installer code with the selected sign-ins. The Relay backup is 2.5's. | 2.5 |
| [plain installer code re-enrolls an explicitly released computer with fresh keys](../../box/bridge-tests/installer-enrollment.test.js#L965) | U2 and U3 cover plain unlink, retained databases (unchanged and changed), prior device revocation, signing-key retirement, and code replay. The stale signed Mac `phones` document and TypeScript's SSH `setup` command belong to the Mac-box link, not ported. | — |
| [probe, SSH and installer code protect independent work and grants](../../box/bridge-tests/installer-enrollment.test.js#L1067) | Installer admission checks pairing and work. U2 checks both unchanged and changed retained SQLite work. SSH admission and full queue inventory remain open. C24 and C34 prove SSH admission keeps an independent setup and its work. The queue inventory of older layouts is 2.6's. | 2.6 |
| [a post-claim edit cancels only the provisional installer roster entry](../../box/bridge-tests/installer-enrollment.test.js#L1134) | C15 verifies retiring the exact provisional member, preserving work, and retrying after the cancellation answer is lost. | — |
| [an expired installer claim can retire its exact entry after a member takes over the issuer’s relay lease](../../box/bridge-tests/installer-enrollment.test.js#L1208) | C6 and C18 verify issuance, takeover, scoped retirement, replicated revocation, replay, the former issuer’s delayed confirmation, and re-enrollment with fresh keys only for the clean copy. | — |
| [cancelling an unconfirmed installer claim fences its delayed confirmation](../../box/bridge-tests/installer-enrollment.test.js#L1385) | C15 verifies that cancellation closes an unused invitation and a delayed confirmation cannot admit the applicant. | — |
| [Mac code re-enrollment retries a lost host key rotation reply](../../box/bridge-tests/installer-enrollment.test.js#L1430) | 2.3's part: U2 re-enrolls by installer code with fresh keys. The Mac's host key rotation is 6.2's. | 6.2 |

### setup-judge

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [each verdict, as a Mac adding a computer hears it: nothing there, one of ours, this very Mac, a member of another setup (its main computer unheard of for weeks: still not free), another setup's main computer, a machine with old setup records, a lone box](../../box/bridge-tests/setup-judge.test.js#L77) | C5 checks the verdicts through both residents. The remaining variants read the Mac-box link (`KUVO_BOX=mac`, `macPeers`), not ported. | — |
| [an older box, with no card, is judged by its link.json: set up from iMac, it needs an update first; set up from this Mac, it's ours; one ~/.kuvo-code and an app's box of another setup on one computer are two](../../box/bridge-tests/setup-judge.test.js#L129) | C5 covers legacy probe lines beside another setup. The remaining probe fixtures and local discovery are open. The remaining fixtures use the Mac-box link, not ported. | 2.6 |
| [the probe's lines are what a box's link.json says: a box writes it as the probe reads it](../../box/bridge-tests/setup-judge.test.js#L154) | Existing setup tests R1–R2 prove the Rust card writer and C5 the probe's verdicts. The byte-for-byte vector is the Mac-box `link.json` writer, not ported. | — |
| [Kuvo Code opening on your Mac mini, which MacBook set up: it attaches to the box that's there, in place, and makes none of its own; its main computer long unheard of changes nothing](../../box/bridge-tests/setup-judge.test.js#L180) | C8 proves local attachment to current and older machine homes, including an old main’s last-seen record. Mac Helper handoff stays with 6.2. | 6.2 |
| [Kuvo Code opening where it has its own box: it goes on using it, with nothing else here, beside a ~/.kuvo-code of its own setup, or beside another's (two boxes, settled later), and an app from before cards keeps its own too](../../box/bridge-tests/setup-judge.test.js#L216) | C16 verifies own installation selection beside the same or another setup, the old engine’s database, and a former main now attached as a member. | — |
| [here is told where the app's own box is and which folder is the machines', never guesses: without either it says so and stops](../../box/bridge-tests/setup-judge.test.js#L256) | C16 proves both required inputs through the deployed here command. | — |
| [here says whether the box there runs: its keeper running now, the box it attaches to](../../box/bridge-tests/setup-judge.test.js#L263) | C17 recognizes the legacy Unix keeper while it runs. Native startup stays with 8.1. | 8.1 |
| [Kuvo Code attached to a box in place says so to it (box route, as the app runs it there): its card says the app is there from then on; a phone can't say it](../../box/bridge-tests/setup-judge.test.js#L281) | Existing setup test R2 covers the authorized attach marker and refusal. | — |
| [a box its Mac removed is no box, whatever's left of it: its keeper still ending, or marked off before its way to start went; and beside the app's own, no second one](../../box/bridge-tests/setup-judge.test.js#L299) | C8 and C17 cover stopped and exiting keepers. C16 verifies the app stays with its own installation when the other startup entry is gone. | — |
| [what in the app's own box folder says a box ran there is the vector's, which the app's tests hold the app's list to](../../box/bridge-tests/setup-judge.test.js#L331) | C16 reads the shared vector and verifies each marker through here. | — |
| [an unsupported setup card cannot be mistaken for an empty computer](../../box/bridge-tests/setup-judge.test.js#L336) | C5 and C16 verify the public judge refusal and the local startup refusal without changing the saved card. | — |

### mac-installing

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a Mac's note left by a connect cut off goes once it no longer counts; one under way stays](../../box/bridge-tests/mac-installing.test.js#L20) | The expired note is cleared by the release drift scheduler in updates/keep.ts. Released-Mac drift repair remains open. | 7.2, 7.3 |

### add-address

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [an address is a host's name, user@host or a Host from ~/.ssh/config; anything ssh would read otherwise is refused in words](../../box/test/add-address.test.ts#L13) | C13 checks exact address refusals before SSH and C9 uses literal addresses and aliases. | — |
| [the hosts suggested are ~/.ssh/config's Hosts and those of the files it includes, never a pattern, nor one already added](../../box/test/add-address.test.ts#L24) | C13 verifies relative, home-relative and absolute includes, sorted matches, recursion, duplicates, filters and missing configuration. | — |
| [the files go as one tar the system's own tar unpacks, each whole and with its mode](../../box/test/add-address.test.ts#L55) | Structural: Rust's SSH Add copies its own release and the selected files through its own guarded commands (C9, C30), not TypeScript's tar. | — |

### add-seed

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a sign-in that renews itself is never one to give; a key and GitHub Copilot's are](../../box/test/add-seed.test.ts#L14) | C7 verifies receiving only reusable sign-ins. C10 verifies issuer selection and delivery of a reusable GitHub token and keys while excluding rotating sign-ins. | — |
| [of a box's sign-ins, a new computer gets each account's one in use that stays the same, never an integration's own](../../box/test/add-seed.test.ts#L22) | C9 and C10 verify that the active API and stable Copilot sign-ins reach the new computer while inactive, MCP and rotating sign-ins are excluded. | — |
| [settings go without what names this computer alone, with keys' files named as the other keeps them](../../box/test/add-seed.test.ts#L34) | C9 preserves the model and rewrites key file references for the target. It drops the source shell and worktree. | — |
| [the computer added takes them once: its own sign-in for an account stays, one that renews itself is refused, and it says how many, never what](../../box/test/add-seed.test.ts#L42) | C7 covers the deployed seed command end to end. | — |
| [no selection copies no sign-ins or keys and settings do not carry inline secrets](../../box/test/add-seed.test.ts#L80) | C24 uses an empty selection and verifies that the target gets only the model, with no key, Engine import or inline tokens. | — |
| [a selected catalog key uses the trusted integration configuration](../../box/test/add-seed.test.ts#L107) | C7 uses the receiving catalog for seed intake. C9 replaces the source's inline GitHub configuration with its catalog entry and the selected key's file reference, preserving the disabled setting. | — |
| [an SSH seed retry can configure its selected integration after adoption already saved settings](../../box/test/add-seed.test.ts#L122) | C35 verifies recovery through live Rust residents on WSL. It fills only the missing integration from the receiving catalog and preserves the existing settings and key. The original TypeScript seed test passes. | — |

### add-uninstall

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [uninstall deletes the desktop identity even if the engine and link are already gone](../../box/test/add-uninstall.test.ts#L9) | U5 covers stopped local uninstall. Legacy remote uninstall (see "Structural differences"): TypeScript's SSH uninstall script isn't sent by Rust. | 7.1 |
| [uninstall reports incomplete cleanup if the desktop folder cannot be deleted without an engine](../../box/test/add-uninstall.test.ts#L30) | U11 covers the stopped local command without an engine. Legacy remote uninstall (see "Structural differences"): TypeScript's SSH uninstall script isn't sent by Rust. | — |
| [disconnecting a shared box reports a failed departure and keeps its identity](../../box/test/add-uninstall.test.ts#L52) | Legacy remote uninstall (see "Structural differences"): the script's shared-box departure; a Rust member departs by its signed unlink (U3, U6). | — |

### file-addresses

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [each name comes back as the file it names](../../box/test/file-addresses.test.ts#L38) | [File conformance](rust-files-coverage.md) verifies reads with the shared address vectors. Windows file-address behavior is in 6.3. | 6.3 |

### install-offer

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a saved wipe approval is tied to the old installation and only the erasing phase removes it](../../box/test/install-offer.test.ts#L8) | U8, U10 and U19 verify the saved directory identity, app-owned approval and stopping, and resume before the installer offers reinstall. The released installer consumes the old app receipt on successful reinstall under 7.2. | 7.2 |
| [an app member wipe resumes after detach and yields only a member receipt](../../box/test/install-offer.test.ts#L47) | U17 verifies durable detach, Keychain failure and retry with only a member receipt. U19 verifies the live member wipe and the installer verdict after it. | — |

### install-verdict

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [fresh: nothing of Kuvo Code's here, or only what's nobody's data (the engine's download, caches, the desktop app's own folder)](../../box/test/install-verdict.test.ts#L32) | C19 verifies fresh, empty and cache-only homes through installer status. | — |
| [ours: a Mac's own box in its home; `new` finishes it only while what starts it isn't in place](../../box/test/install-verdict.test.ts#L45) | Open | 6.2, 7.1 |
| [ours, moved by the box itself: a move that's done is never run again, whatever it still owes (opening or updating Kuvo never waits on the Keychain); its helper not in place, `new` starts it](../../box/test/install-verdict.test.ts#L57) | Open | 2.6, 6.2 |
| [a new box's making cut short isn't a box yet: fresh, to be made again](../../box/test/install-verdict.test.ts#L74) | Open | 7.1 |
| [app-07: an earlier app's data in its folder, no box of its own there](../../box/test/install-verdict.test.ts#L81) | Open | 2.6 |
| [app-box: a keeper build's box ran in the app's folder](../../box/test/install-verdict.test.ts#L89) | Open | 2.6 |
| [moving and stuck: a move's journal, before and past the point it goes back from; one that can't be read is stuck](../../box/test/install-verdict.test.ts#L96) | Open | 2.6 |
| [waits: another process holds the move's lock; one that's gone holds nothing](../../box/test/install-verdict.test.ts#L111) | Open | 2.6 |
| [what a move that's done left to finish holds the lock without a move: bringing saved sign-ins over, or settling what asks nothing, never keeps Kuvo from opening or updating](../../box/test/install-verdict.test.ts#L128) | Open | 2.6 |
| [back: moved back, it moves again only when asked](../../box/test/install-verdict.test.ts#L147) | Open | 2.6 |
| [machine and two: a machine's box in the home is never made over, with or without an earlier app's data](../../box/test/install-verdict.test.ts#L154) | C19 verifies machine, two and fresh after startup is disabled through installer status in the released app fixture layout. | — |
| [on Linux a box's start script alone says a machine's box is there, but one the installer was cut short making](../../box/test/install-verdict.test.ts#L169) | C19 verifies Linux start-script detection and an interrupted making with retained keys and link files. | — |

### authority-formats

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [SSH setup and seed settings reject explicit unknown versions before writing](../../box/bridge-tests/authority-formats.test.js#L28) | C44 refuses an unknown settings seed in `box adopt` (the verb released Macs run) before writing, on both boxes; Rust took any seed before. The SSH `setup` command and its reservation token are TypeScript's own Add; Rust's Add refuses an unknown reservation format itself (`ssh/connect/reservation.rs`). | — |
| [the preceding and current settings seed and guarded setup token reach their deployed operations](../../box/bridge-tests/authority-formats.test.js#L54) | C44 takes both the earlier seed (no format) and the current one. The guarded `setup` token is TypeScript's own SSH Add, which Rust doesn't run. | — |
| [installer code rejects an older and future prefix before install makes the Box](../../box/bridge-tests/authority-formats.test.js#L69) | C3 proves both invalid prefixes leave the home untouched through the deployed join entry point, including an absent native Windows directory. The full installer’s packing and startup entry points belong to 7.1. | 7.1 |

### setup-merge

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a full setup still has space to save an accepted refusal](../../box/test/setup-merge.test.ts#L14) | No caller: the app never offered merging setups (see "Routes not served"). | — |
| [the roster accepts a source-bound merge receipt and an unused replacement range](../../box/test/setup-merge.test.ts#L24) | No caller: the app never offered merging setups (see "Routes not served"). | — |

### setup-two-boxes

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [this Mac leads a setup and its machine takes it: kuvo/setup says the same on both, each keeps its card, and both number on where they were, the machine from this Mac](../../box/bridge-tests/setup-two-boxes.test.js#L238) | C1 proves the common roster and propagated rename by installer code. SSH enrollment and numbering are open. C9 and C33 prove SSH enrollment into the same setup. Numbering is 5.2's. | 5.2 |
| [a member pairs no phone and adds no computer, naming the main computer, and lists the setup's machines for a phone](../../box/src/link/setup/main-only.ts#L37) | C9 checks a member's Add going to its main and C27 the one-shot refusal. The released `kuvo/machines`, `kuvo/hosts` and `kuvo/link/peers` routes are the Swift Mac front, not ported. The main is unlinked after it hands over (U12, C37). | — |

### setup-mac

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a Mac whose keys were made anew while it doesn't lead lets the setup it led with its old ones go: it numbers as piece 3 says, not as that setup's main computer](../../box/bridge-tests/setup-mac.test.js#L177) | The Mac-box link (`KUVO_BOX=mac`, `macPeers`, Mac `peers` documents) isn't ported (rust-box.md §5). Mac key rotation is 6.2's. | 6.2 |
| [kuvo/setup/events says it now, and again as link.json changes, written here or by another process (setup over SSH)](../../box/bridge-tests/setup-mac.test.js#L197) | The Mac-box link (`KUVO_BOX=mac`, `macPeers`, Mac `peers` documents) isn't ported (rust-box.md §5). The events stream is 9.1's. | 9.1 |
| [a signed setup cannot be replaced over SSH by a Mac with newly made keys](../../box/bridge-tests/setup-mac.test.js#L243) | The Mac-box link (`KUVO_BOX=mac`, `macPeers`, Mac `peers` documents) isn't ported (rust-box.md §5). Mac key rotation is 6.2's. | 6.2 |

### documents

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a machine its main computer's Mac removes leaves that setup with it, and leads one of its own](../../box/bridge-tests/documents.test.js#L273) | U4 verifies that a machine acknowledges its signed unlink from a Rust Mac main and starts its own setup. The TypeScript reference passes. Receiving the earlier signed Mac roster belongs to 7.3. | 7.3 |
| [a machine's Mac sets it up again signing with a new key: it follows that Mac's setup as its new documents say](../../box/bridge-tests/documents.test.js#L285) | The Mac-box link (`KUVO_BOX=mac`, `macPeers`, Mac `peers` documents) isn't ported (rust-box.md §5). Receiving the released Mac's signed roster is 7.3's. | 7.3 |
| [a machine no Mac set up leads a setup of its own; once a Mac sets it up, it follows the Mac's (an empty setup joins); its Mac stops naming a setup, and it follows none, keeping the epoch it had](../../box/bridge-tests/documents.test.js#L361) | Every Rust box starts its own signed, checkpointed setup (C1, U7) and refuses an unconverted one. Following a Mac's `peers` documents is the Mac-box link; the released Mac's roster is 7.3's. | 7.3 |
| [a Mac lets a machine go only by a document that names it in `left` and no longer among its boxes](../../box/bridge-tests/documents.test.js#L582) | The Mac-box link (`KUVO_BOX=mac`, `macPeers`, Mac `peers` documents) isn't ported (rust-box.md §5). The released Mac's roster is 7.3's. | 7.3 |

### devices

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a member its main computer set aside adds no device and vouches for none](../../box/bridge-tests/devices.test.js#L258) | U16 verifies the exact refusal, empty device roster, and absence of a forwarded request. | — |

### devices-two-boxes

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [the desktop app on a member's computer is paired through its own box and reaches every box of the setup, until another device removes it](../../box/bridge-tests/devices-two-boxes.test.js#L319) | `kuvo-box` `tests/peers.rs` (`a_member_forwards_device_pairing_and_revocation_to_the_main` and the next case) proves forwarding, the main's commit, the local-app-only refusal and "This app was removed from your devices." C41–C43 use a desktop paired on the main reaching a member. Two wordings differ, listed in the row's report: TypeScript's "Checking this app with your other computers…" and its member's own name in "“Let my devices connect” is off on …". | — |
| [a removal reaches a member while the primary's inbound device switch stays off](../../box/bridge-tests/devices-two-boxes.test.js#L439) | U4 and the live Noise check cover the persisted off setting, refused pairing, replicated revocation, closed session, refused reconnect and machine unlink. Changing the setting on a live Mac belongs to 6.2. | 6.2 |
| [local uninstall refuses to clear a primary while a member holds an open session](../../box/bridge-tests/devices-two-boxes.test.js#L690) | U9 and the live Noise check verify refusal, continued requests on the same session, the replicated grant and the saved desktop identity. | — |
| [local uninstall revokes its desktop before stopping the box, including a session open to its primary](../../box/bridge-tests/devices-two-boxes.test.js#L729) | U21 and the live Noise check verify the signed revocation on the main, closure of the existing session, refused reconnect, stopped member and retained work. | — |

### peers

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [a machine a Mac removed no longer counts that Mac: its peers and lists go, another Mac's stay](../../box/bridge-tests/peers.test.js#L854) | The Mac-box link (`KUVO_BOX=mac`, `macPeers`, Mac `peers` documents) isn't ported (rust-box.md §5). A Rust box's peers are the signed roster (U1, U6). | — |
| [a Mac's peers document by mail, or passed on by a peer, counts once it's that Mac's signature; a list a peer passes on unsigned, never](../../box/bridge-tests/peers.test.js#L950) | Released beta.1 peers-mail proof remains open. | 7.3 |

### setup-handover

| Reference scenario | Rust status | Owner of remaining work |
| --- | --- | --- |
| [an offline member follows two handovers and the former primary can be unlinked](../../box/bridge-tests/setup-handover.test.js#L392) | U12 verifies catch-up and the signed unlink in the new epoch. The reference passes on TypeScript. The forged leadership and stale authority variants remain with 9.3. | 9.3 |
| [an SSH-enrolled member advertises its accepted epoch and catches up](../../box/bridge-tests/setup-handover.test.js#L428) | C33 and the original reference case verify SSH enrollment at an existing epoch and catch-up to the following main after a disconnect. The Rust case passes on Mac and WSL. | — |
| [unlink retries credential cleanup before acknowledging completion](../../box/bridge-tests/setup-handover-access.test.js#L18) | U3 covers a machine’s durable cleanup fence and restart. Helper and relocated stores remain open. Helper and relocated stores are 6.2's. | 6.2 |
| [an unmatched pre-join pairing requires an explicit enrollment decision](../../box/bridge-tests/setup-handover-access.test.js#L96) | TypeScript's SSH `setup` command with Mac documents isn't ported. Rust's enrollment refuses a home with its own pairing or work (C34, installer admission). | — |
| [local uninstall refuses a primary before clearing identity or stopping it](../../box/bridge-tests/setup-handover-access.test.js#L124) | U9 verifies refusal with the main running and U5 verifies standalone uninstall. | — |
| [access routes return committed receipts from the main and through a member](../../box/bridge-tests/setup-handover-access.test.js#L143) | U1 proves the main’s durable unlink receipt and C43 a paired device's unlink through a member, kept on the main. Device pairing and removal through a member are proved in `kuvo-box` `tests/peers.rs`. | — |
| [forwarded computer changes carry receipts through the member route](../../box/bridge-tests/setup-handover-access.test.js#L163) | U6 covers a forwarded plain unlink and a lost reply, C43 a paired device's unlink and its replay after revocation, and C37 a rename asked on a member. A writer handover is 5.2's. | 5.2 |
| [a scoped rename cannot overwrite a later name after primary handover](../../box/bridge-tests/setup-handover-access.test.js#L173) | C37 renames through a member and C43 keeps a paired device's decision on the main. Carrying that decision to a new main across a handover is the decision ledger's move with the setup, 9.3's. | 9.3 |
| [live permission replies from paired clients expire across pc5 reconnect](../../box/bridge-tests/setup-handover-access.test.js#L207) | 2.3's part: a device's grant is checked again on the computer that decides (C41–C43). Live permission replies are 2.2's. | 2.2 |
| [clients share machine changes and revocations across three boxes](../../box/bridge-tests/setup-handover-access.test.js#L303) | C37 (rename on a member), C43 (a paired device's unlink through a member) and U6 cover the changes; `kuvo-box` `tests/peers.rs` covers pairing and revocation through a member. The reconnect wording "Checking this app with your other computers…" differs (see the desktop pairing row). | — |
| [online unlink from a member keeps the target’s sessions and bots standalone](../../box/bridge-tests/setup-handover-removal.test.js#L14) | U6 verifies the target’s standalone setup, unchanged session and bot files, the delivered acknowledgment on both other computers and replay of the original receipt. | — |
| [an offline member is unlinked at commit and wipes after returning](../../box/bridge-tests/setup-handover-removal.test.js#L33) | U14 and U20 verify the offline revocation and replicated pending row. The member returns, verifies its configured disk backup, erases its installation, and the observing member sees completion. | — |
| [revoked Relay-only headless member accepts a verified removal export after reconnect](../../box/bridge-tests/setup-handover-removal.test.js#L63) | U27 verifies the signed choice prompt after revocation, its durable fence through restart and cancellation. Accepting and verifying a separate export after reconnect remains open. Accepting a separate export is a prepared removal, which has no caller (see "Routes not served"). | 2.5, 6.2 |
| [revoked Relay-only app-owned Mac with a shutdown write accepts a verified removal export after reconnect](../../box/bridge-tests/setup-handover-removal.test.js#L63) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5, 6.2 |
| [revoked Relay-only app-owned Mac with a lost export accepts a verified removal export after reconnect](../../box/bridge-tests/setup-handover-removal.test.js#L63) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5, 6.2 |
| [unsupported erase layout stays pending and can cancel without losing work](../../box/bridge-tests/setup-handover-removal.test.js#L279) | U15 verifies the signed review and cancellation, standing alone after cancellation, and preservation of saved work. | — |
| [a missing computer stays wipe-pending across primary restart](../../box/bridge-tests/setup-handover-removal.test.js#L296) | U13 and U14 verify both lists, the observing member, and the pending row after a main restart while the target remains offline. | — |
| [a lost disk closes a pending wipe and preserves the key revocations](../../box/bridge-tests/setup-handover-removal.test.js#L309) | U14 verifies replay, preservation of the revoked key and signing key, and removal of the pending row. | — |
| [unlinking the only computer wipes its local setup](../../box/bridge-tests/setup-handover-removal.test.js#L327) | U7 verifies the signed receipt and directory retirement on a sole Unix resident without a keeper or configured backup. U10 verifies the reinstall gate. The full three-computer prelude, action list, keeper, and native Windows remain open. C37 proves the lone main's actions. The keeper is 7.1's and native startup 8.1's (the native wipe itself: `tests/windows_wipe.rs`). | 7.1, 8.1 |
| [a sole primary can supersede and cancel a prepared removal](../../box/bridge-tests/setup-handover-removal.test.js#L366) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". | — |
| [a pending wipe follows the setup through handover](../../box/bridge-tests/setup-handover-removal.test.js#L395) | U24 verifies the signed pending operation on the successor, catch-up over removal mail, the source’s wipe and completion, and the update on the former main. | — |
| [a failed pre-wipe backup leaves the removed computer’s data in place](../../box/bridge-tests/setup-handover-removal.test.js#L412) | U20 verifies the missing disk diagnostic in the local log, the unprepared signed wipe, untouched local work, and the pending row until the backup can be verified. | — |
| [move all verifies accepted ownership before wiping the source](../../box/bridge-tests/setup-handover-export.test.js#L14) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.4 |
| [an offline Relay source completes its accepted moves and export on reconnect](../../box/bridge-tests/setup-handover-export.test.js#L56) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.4, 2.5 |
| [an encrypted export survives wipe and imports through restore](../../box/bridge-tests/setup-handover-export.test.js#L110) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [a missing listed attachment blocks a requested export and wipe](../../box/bridge-tests/setup-handover-export.test.js#L181) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [legacy export readiness cannot authorize a wipe](../../box/bridge-tests/setup-handover-export.test.js#L210) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [a failed requested export revokes access and keeps source data](../../box/bridge-tests/setup-handover-export.test.js#L281) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [an unreachable source keeps a requested export and wipe pending until it returns](../../box/bridge-tests/setup-handover-export.test.js#L308) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [an offline source’s accepted export preparation survives primary handover](../../box/bridge-tests/setup-handover-export.test.js#L337) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [move-only wipe waits for an explicitly revised, byte-verified queue plan](../../box/bridge-tests/setup-handover-wipe.test.js#L16) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.4, 5.2 |
| [removal preview discloses unselected payloads and missing retained artifacts](../../box/bridge-tests/setup-handover-wipe.test.js#L84) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [an unreadable bot remains unresolved and blocks move-all deletion](../../box/bridge-tests/setup-handover-wipe.test.js#L114) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.4, 5.1 |
| [a revised removal keeps completed moves and replaces a failed export](../../box/bridge-tests/setup-handover-wipe.test.js#L138) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.4, 2.5 |
| [a WAL checkpoint preserves an accepted wipe generation](../../box/bridge-tests/setup-handover-wipe.test.js#L165) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [source work added after readiness invalidates the wipe grant](../../box/bridge-tests/setup-handover-wipe.test.js#L197) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [a session attachment added after readiness invalidates the wipe grant](../../box/bridge-tests/setup-handover-wipe.test.js#L232) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [a session attachment changed after readiness invalidates the wipe grant](../../box/bridge-tests/setup-handover-wipe.test.js#L232) | No caller: the app's Remove sends a plain unlink or unlink and wipe (`gpui/kuvo_box/src/areas.rs:1159`), never a prepared removal (`prepare`, `supersedes`, `removal-plan`), and Rust refuses one ("Wipe preparation is unavailable."). See "Routes not served". (2.3's part.) | 2.5 |
| [a deleted member retries a lost completion from outside its folder](../../box/bridge-tests/setup-handover-wipe.test.js#L266) | U18 verifies the same sealed frame across a relay disconnect, the retired source’s signature, the fresh reply identity, and cleanup after acknowledgment. | — |
| [a mixed-build update cut and lost move reply survive disk loss, restore, and replay](../../box/bridge-tests/setup-handover-recovery.test.js#L258) | 2.3's part: none; mixed TypeScript-beta and Rust builds are out of scope (user, 11-23), and moves, backups and recovery are 2.4, 2.5 and 9.3's. | 2.4, 2.5, 9.3 |
| [relay lease: a two-computer main pairs a phone and adds a computer with the other stopped](../../box/bridge-tests/setup-handover-lease.test.js#L31) | C2 covers code issue and enrollment under the lease, and U1 and U4 a main committing membership and device changes alone. Phone pairing (`kuvo/phones/pair`) is the retired phone app, not ported. | — |
| [main saves alone: after unlinking one of two computers new items get numbers](../../box/bridge-tests/setup-handover-lease.test.js#L111) | U1 proves revocation with only the main online. Queue allocation following removal is open. | 5.2 |
| [main saves alone: a dead standby is unlinked in one request](../../box/bridge-tests/setup-handover-lease.test.js#L144) | U1 proves the one-request unlink of an offline member and its stable replay. Standby receipts aren't ported (rust-box.md §5). | — |
| [unlinking the main of two computers hands its role to the other, on an older version, and unlinks it](../../box/bridge-tests/setup-handover-lease.test.js#L225) | C45 hands over and unlinks the old main between two Rust computers. A taker on an older version is 9.3's. | 9.3 |
