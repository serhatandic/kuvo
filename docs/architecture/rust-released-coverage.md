# Released Mac coverage (7.3)

The public predecessors are 0.5–0.7.2 and 0.8.0-beta.1. The latter's peer lists
are unsigned and authoritative only for their direct SSH enroller. The
current signed setup path continues to use the accepted checkpoint. The
TypeScript beta beyond beta.1 is not a live compatibility target.

## Part A: historical setting verbs and unsigned roster mail

| Case | Proof |
| --- | --- |
| R1 | The two tagged machine homes in the `compat` conformance area keep their keys, secret and name at layout 23. The beta.1 machine receives a packet written by the tagged bundle, and keeps its newer roster at the original path and shape. |
| R2 | A beta.1 Mac with no saved address gives its first roster. The live computer list includes the named computers other than the local key. A malformed peer is omitted. An older list and a list sent by another peer change nothing; a further direct Mac list removes a computer. The agent announcements provide deterministic delivery barriers. |
| R3 | The beta.1 Mac's tagged SSH transcript reads unowned settings, refuses a change before adoption, seeds them, changes them, saves a key, reads them, and reads bots through a running resident. Repeated adoption does not overwrite the updated settings; clearing the key removes its file. The historic reader ignores additive settings and route fields. |
| R4 | The two released app homes still move their conversations, messages, attachments, and settings without changing the original app's link file. |

Part A results: Mac TypeScript and Rust all six **released** cases pass;
native Windows, WSL Ubuntu 24.04 (musl), and Linux (static musl on lokum in a
one-CPU/1-GB container) each pass four machine cases, with the two Mac app
moves inapplicable. The Rust engine-sessions area passes 81/81; TypeScript
compile check passes. The Rust baseline failed exactly on the missing
beta.1 roster packet and the missing `box read` command.

The full both-box `compat` run additionally includes the current TypeScript
beta durable fixture: TypeScript 7/7, Rust 6/7. The current-beta case fails on
a repeated run because `agents/sessions/ses_golden/session.json` has added
idle/outcome fields. The Foreman assigned this regression to 5.1, not to
released compatibility. The released tests remain unchanged and green.

The differential runner opened the same tagged beta.1 machine seed in both
binaries and compared `GET kuvo/config` and `GET kuvo/bots` and the home
files. Configuration, the historical bots array, identity and the legacy
roster projection match. The full comparison reports additional modern bot
fields (elsewhere, held, pendingComputers and refused), runtime-file
projections, signing seed and document counters. These are outside Part A;
the Foreman assigned the modern fields/runtime discrepancies to their
respective resident owners. The historical reader ignores those additive
fields. The exact released settings transcript and roster updates are
also compared against the same tagged oracle by R1–R3.

| TypeScript case | Port / remaining owner |
| --- | --- |
| `peers.test.js` 44, 57 | R1–R2: on-disk legacy projection, live newer, older and non-enroller lists, peer omission. |
| `peers.test.js` 77, 100 | Not served by design (below); R9 removes an away beta.1 Mac instead. |
| `peers.test.js` 878 | R2: an address-less Mac's roster mail is taken. The signed enroller's no-answer case is TypeScript-beta-only (below). |
| `peers.test.js` 950, 980 | R2: a peer cannot supply an unsigned roster; the unsigned list isn't a signed document. Signed legacy authority is TypeScript-beta-only (below); a beta.1 Mac enrolling again as Rust is 9.3. |
| Tagged `compat.test.mjs` | R1, R3, R4. Current-beta durable case owned by 5.1. |
| `box read/adopt/change/key/route/personalities` | R3 exercises the binary; R6 runs beta.1's own MachineBox shell lines through the engine runtime and the pack's delegate; R7 the personalities save. |

## Part B: overwritten tools and the released command path

| Case | Proof |
| --- | --- |
| R5 | `compat-repair`: an earlier Mac's launcher, keeper and browser files are put back from the selected signed pack (not during `run/mac-installing`); a sound visit writes nothing; the stale `bin/.own` goes; `run/repair.json` records it. A damaged saved pack is removed and only the running release's signed pack is fetched again; a bad download changes nothing. The live saved keeper (`bin/.kuvo-start-keeper`) repairs an overwritten `kuvo-start` and `kuvo-launch`, moves a day-old `run/attached` to `run/older-mac`, registers its own `@reboot` line on Linux, repairs a later visit, and keeps the same resident answering. Both boxes give the same busy, repaired and sound transcript for the same overwrite. The 0.7 leave-running guard (its tagged shell) holds exactly while `run/link.seen` is fresh. |
| R5b | `compat-repair`, the 0.7 phone link: a 0.7.2 Mac with its hidden phone-link setting on copies its own bridge over `bin/kuvo-link.js` (through `bin`, into the installed release) and runs its `setup`, which points the computer's `run/link.json` at the Mac's relay (by default `ws://127.0.0.1:8790`) and name, and starts its bridge as this computer; a repair never puts `run/link.json` back. The keeper keeps a folder at `bin/kuvo-link.js.new` in each release (made as it's staged, and by repair for releases from before), so the tag's own copy command fails before writing and the Mac's sync stops. The case replays both of the tag's commands with its bridge: the copy fails, the delegate and `run/link.json` stay byte for byte, no bridge starts. Before, the copy went through. Passed on Mac and WSL2 (static musl). |
| R6 | `compat-shim`: the pack builder emits `bin/kuvo-link.js`, a delegate that only forwards `box adopt/read/change/key/route/personalities` to `bin/kuvo-box` (stdin, stdout and exit code through). beta.1's tagged `RemoteEngineInstaller.script` and `MachineBox.lastLine` lines find the Rust-installed pinned engine (beta.1's own 2.0.32 is absent, so its newest-engine fallback) and run its SSH transcript, every verb through the delegate. The pack test (`release-catalogs`) checks the delegate and the saved keeper in all five target packs. |
| R7 | `compat-shim`: `box personalities` merges beta.1's library at a main computer, answered as before (`personalities`, `removed`, `operation`, `save`); a member refuses with the main-computer message. The Rust command hands it to the resident's internal `kuvo/personalities/exchange`. |

| R8 | `compat-repair` on WSL 2 (real Windows Task Scheduler, disposable tasks): `box wsl-startup <distro>` (the installer's same registration) registers this installation's hidden sign-in task for the saved keeper, starts it so Windows runs the keeper inside the distribution, keeps only Linux folders in the saved PATH, refuses another distribution, and `uninstall --check` / `uninstall` report and remove the task (one already gone counts as removed). A task an earlier release registered for `bin/kuvo-start` is registered again for the saved keeper with its account and trigger, and a later overwrite can't stop it starting. The Linux installer registers the task instead of a crontab line on WSL 2; a released WSL machine's upgrade registers it again. |

Part B results (Rust): macOS `compat-repair` 5/5 (2 WSL-only skips), `compat-shim` 2/2,
`compat` 7/7; TypeScript passes every case that applies to it (the saved keeper, the shim and
WSL are Rust-pack only). Linux (static musl, lokum, one CPU / 1 GB): repair 4/4, shim 2/2,
released compat 4/4. WSL 2 Ubuntu 24.04 (musl): repair 6/6, shim 2/2, released compat 4/4.
Native Windows: repair 3/3, shim 2/2 (the delegate under the pinned Windows engine), released
compat 4/4. The app moves need APFS, so they don't apply off the Mac. Where no Bun is installed,
the current-beta home is generated with the pinned engine's Bun; the TypeScript box can't make or
keep that home on native Windows (it syncs folders, which Windows refuses), so only that case
skips there.

Final 7.3 results (Rust): macOS, Linux (musl, one CPU / 1 GB) and WSL 2 pass `compat-repair`,
`compat-shim`, `compat-stays` and `compat` (R1–R10 and the current-beta home); native Windows
passes every case that applies to it.

Lighter than TypeScript, same answers: a repair round on WSL 2 asks Windows about the sign-in
task only until it's seen starting the saved keeper (`run/wsl-task.keeper`), not each round.
That saves a few PowerShell starts (seconds of CPU) at every start, visit and hourly check.

**Row 9.3: the Helper's keeper path.** Kuvo Helper starts `bin/kuvo-start` itself
(`mac/helper/Sources/KuvoHelperKit/BoxHelper.swift`, `start`, its folder check and its version
read). On a Rust pack it must start `bin/.kuvo-start-keeper` when `bin/kuvo-box` and that file
are there, and `bin/kuvo-start` otherwise, as `kuvo_keeper::shell_keeper` picks. The proving
case: a Helper test where the Rust pack's `bin/kuvo-start` has been replaced by a 0.7 Mac's
(`exit 1`) still starts `keep` from the saved keeper, which then repairs `bin/kuvo-start`; and
the 9.3 rehearsal's released-Mac visit to the Mac's own box.

## Part C: `stays` and `next` items

| Item | Proof or owner |
| --- | --- |
| 0.7 files, keeper, leave-running | R5. The Helper's own keeper path is row 9.3 (below). |
| 0.7 first-launch | `compat-stays`: `kuvo/accounts/found` lists an opencode's keys and sign-ins (never a key), the engine's shell keys and connected providers, and the coding agents, saying which parts weren't read; `/use` copies a key into the engine once, refuses a sign-in and one that's gone. The Rust box advertises `accounts.found`. New in Rust (`serve/found.rs`). |
| 0.7 engine-stop | `compat-stays`: with `run/stopped`, `kuvo/info` says stopped, the engine's routes answer "The engine isn't running.", there's no Stop, and Start takes the older Mac's Stop away. |
| 0.7 visits | `updates`' "the shell keepers wait for a preparing member, then an offline computer catches up" seeds `run/older-mac` and an older Mac's launcher and still updates the fleet (7.2); R5 records the visit. |
| 0.7 keeper-number | `bin/kuvo-browser.js`, which carries `keeper: 51`, ships unchanged in every Rust pack (`release-catalogs`); its own scenarios are `browser-keeper-version.test.js`. |
| 0.7 app-agents-stopped | Only for a box still in the retired app's folder. A Rust Mac box always lives in its own home: the move takes it there and leaves `run/agents-stopped` behind (`kuvo_move/src/mac.rs`, move cases C1/C2). |
| 0.7 bot-json-job | `agents-bots`: a changed job's line is in the bot's `bot.json` beside its `job.json`. |
| 0.7 own-envelope | `compat-stays`: a message a client wrote the blocks of itself (`text`, no `words`) reaches the engine as written, with `metadata.kuvo.parts`; a plain one gets none. The phone's `<from-phone>` marking goes with the phone app. |
| 0.7 limits-own-numbers | Row 5.4: it sits on peer plan limits (`limits-peers.test.ts`, all open there). |
| beta.1 box-read-change, peers-list | R1–R3, R6. |
| beta.1 deleted-bots | `agents-bots`: a deleted bot is first in `bots/deleted.json`. |
| beta.1 mac-moves | The live projection is not served by design (below). At that Mac's own switch: a finished move needs nothing taken in, as its original is gone and it lives only where it went. A move cut short after it switched (`movesUnderWay`, stage `switched`) that left this Mac is finished by the move: its original is retired through the staged pinned engine, so it's listed once, where it went (9.1, `rehome`). One that left a machine is told to the user (`rehome`, "a released Mac move refuses unsafe inputs and can be tried again"), its original left there. |

**Removing a released beta.1 Mac (R9), a deliberate difference.** In TypeScript a machine
never removed a Mac (`DELETE` answered 409 "A Mac can't be removed from here.") and a legacy Mac
that stopped writing aged out after 30 days of the box running. Rust doesn't age legacy Macs out
(below), so that answer would be a dead end: a beta.1 Mac that never updates would stay listed
for good. Rust shows it away once the relay finds it gone (or after 30 minutes unheard), offers
Remove on its row (`removal: {choices: ["unlink"]}`, as the app opens it) and lets it go through
`kuvo/computers/<key>/unlink` (and `DELETE`), with the computers it listed. A signed Mac and any
computer in a setup keep the setup's removal. `compat`'s beta.1 roster case proves both boxes
show it away, and that Rust removes it while TypeScript keeps its 409.

**Only TypeScript betas after beta.1 sent these, not a live target.** Neither tagged release (0.7.2,
beta.1) signs documents or mails time zones (`macSign`, `signDoc` and `"zone"` appear in neither
tag's app or link sources). So the signed-Mac and zone-mail cases these maps give 7.3 come only from
TypeScript betas after beta.1, which every computer leaves together:
`documents.test.js` (two mains at one epoch, a phone staying with its signed Mac, an older Mac
beside a newer Mac's setup, the original signed personalities kind), `setup-mac.test.js`'s old
signed setup over SSH, `time-zone.test.ts`'s legacy count ties and `peers.test.js` 745 (zone mail),
`peers.test.js` 875 (a legacy Mac with a saved signing key), 885 (the per-peer signed personality
library) and 947/980's signed legacy authority. `setup-handover.test.js`'s older receiver of
move evidence is an earlier TypeScript build, not a released Mac. The released Macs' paths are R1–R9 and Part C.

**Not served by design** (the lead, 2026-11-25): beta.1's `kuvo-link.js setup` (its
phone link sync; the phone app is dropped), `kuvo-link.js leave <key>` (removing a machine
from a beta.1 Mac before it updates), `box bot-keys-refresh` (the TypeScript box refused it
too), the live projection of a beta.1 Mac's legacy `moved` list while it runs beside Rust
computers, and ageing a legacy Mac out after 30 days of running (`peers.test.js` 77, 100): its
phones go with the phone app, and Remove above takes the Mac off. The delegate refuses the three commands with exit 2: "Update Kuvo Code on this Mac to use this computer."

**The delegate goes with the TypeScript box**, 4 weeks after the last switch, with the
`box read/change/key` markers.

Rust differs from the TypeScript structure here on purpose. Repair verifies the signed
envelope and the pack digest, then hashes each installed file against the packed manifest and
extracts only the wrong files into a draft beside the release, renaming each into place; the
TypeScript keeper copied back `bin/.own` by modification time. A beta.1 home opened by Rust
leads its own setup, so `box personalities` saves through the setup rather than the legacy
file, and needs the resident (the keeper keeps it running).

**R10, the beta.1 Mac reads the machine's agents.** `compat`'s beta.1 roster case sends the
Mac's own `ask: "agents"` mail and opens what the machine mails back with beta.1's link itself
(its one bundled file, copied from the tag; `compat/released-reader.mjs`): the machine's
conversations, newest first, named as the Mac names its own ("New session" for one without a
title) and with their project. Rust had sent no project and left untitled conversations out;
`announced_agents` now names them as TypeScript does (`kuvo_peers/src/setup_lists.rs`). R2 already
proves the other way. beta.1 ignores the fields it doesn't know (`libraryCopy`, `outputCopy`,
`activity`, `moving`).

## Part D: what the other maps gave 7.3

| Map, case | Verdict |
| --- | --- |
| Engine: `models-starred` 3 | Covered by the Mac move: `favoriteModels` becomes `box/models.json` (`kuvo_move/tests/mac_stage.rs`). |
| Engine: `attachments-go` 1 (the Mac app's copies), the released Mac copy location | TypeScript-beta only: neither tag sets `KUVO_MAC_ATTACHMENTS`. The move carries the app's `Attachments` (`kuvo_move/src/mac.rs`). The rest of case 1 is 4.1's. |
| Engine: `attachments-go` 3 | Covered: `kuvo_engine/tests/resident.rs` keeps an attachment a branch names by its Windows path (`ses_sourceWin`). |
| Engine: `session-notes-writers` 6, `run/notes` | Covered on both boxes: `engine-sessions` "concurrent session note writes…" waits on a held `run/work/.notes.lock`. Neither tag takes a notes lock, so no released process writes beside Rust. |
| Engine: `worktrees` 15–16 | Row 6.3, which serves the worktree routes (Rust serves none yet). Its case replays beta.1's calls (`Workspace.swift`): `POST kuvo/worktrees {project, branchPrefix}`, `GET kuvo/worktrees` and `?records=1`, `POST kuvo/worktrees/record`, `POST kuvo/worktrees/remove {path, forget \| discard}`, and `POST kuvo/worktrees/rename` turned away with the machine's name kept. |
| Engine: `engine-own-tools` 2–3, `own-box-engine` Mac launch settings and attribution | beta.1 never starts its engine over a newer box: its `refuseScript` exits 75 on the Rust pack's `bin/box-version`. 0.7.2 starts one with its own launch script and settings, and Rust adds nothing to it; R5 repairs the files after. The retired app's own box went with the app (2.6 move). |
| Engine: `own-box-engine` Helper launch notes, HOME with a trailing slash | Row 9.3 (the real Helper). |
| Engine: phone message decoration | The phone app is retired (Part C, own-envelope). |
| Engine: `run/link.seen`, `run/link.version` | `link.seen`: R5 (0.7's leave-running guard). `link.version`: the box's own marker; no tag reads it. |
| Keeper: stale Mac visit, saved launcher | R5. |
| Keeper: `setup-mac.test.js` old signed setup | TypeScript-beta only (above); the writer handoff is 9.1. |
| Adding: beta.1 peers mail; earlier released Macs adding and removal | R2. A machine a released Mac adds runs that release, which the fleet updates (7.2: U18–U19, U24–U25, U73); R9 removes an away beta.1 Mac. |
| Adding: a phone's Add a Machine, Remove, Uninstall and Forget (`kuvo/machines`, `kuvo/hosts`) | The phone app is retired. |
| Adding 413, setup "different terms", "phone stays with its signed Mac", "older Mac coexists", "altered part", "peer announces its setup", "zone count ties", "no known address", "legacy library", "forwarded signed roster" | TypeScript-beta only (above). No tag reads `agents.setup` either. |
| Setup: SSH personalities | R7. Label restores are 2.5 and 5.2. |
| The row's `personalities-box.test.js` | The setup map's B1, B5, B18 and B19; the app folder's libraries are 2.6's move and a bot's retelling 5.1's. A beta.1 Mac's library meets the machine's through R7. |
| Setup: released peer mail readers | R1–R3, R6–R7, R10. |
| Updates: `update-from-before`, `update-real-keeper` and the predecessor updater rehearsals | 9.1: the predecessor updater is a TypeScript beta's (beta.30). 9.3: a 0.7.2 Mac and a beta.1 machine straight to Rust, with the real Helper. Repair is R5. |
| Updates: `run/link.json` `macMoved`, `macPeers` | TypeScript-beta fields (neither tag has them); `kuvo_setup/src/actor.rs` carries them. |
| Settings: Mac device switch and relay (771–855) | The released setting is carried: the move turns `phoneLink` and `phoneLink.relay` into `run/mac-link.json` (`kuvo_move/src/mac/preferences.rs`), which `kuvo_setup/src/mac_host.rs` applies. The switch on This Mac's page is 6.1's: Rust shows it off and unchangeable (`kuvo_services/src/settings/computer.rs:91`). |
| Peers: `peers.test.js` 2, 22, 24–25 | R1–R3; their signed parts TypeScript-beta only. 3–4: not served by design. 18–19: TypeScript-beta only. 23: beta.1 machines go box to box until the fleet updates them (7.2); a beta.1 Mac's path is R7. |
| Peers: `mac-peers.test.js` 1 | R2 (the Mac's agents in) and R10 (the machine's out). |
| Peers: `devices.test.js` 3–4 | TypeScript-beta only: no tag pairs a desktop (`kuvo/devices/pair`). |
| Peers: `devices-two-boxes.test.js` 1, 5 | 1: the phone app is retired. 5: an earlier TypeScript build's signed copies, 9.1. |
