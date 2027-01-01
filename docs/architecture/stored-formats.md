# Storage and message version inventory

Every file family Kuvo keeps on a computer, and every message family on the wire, with the rule that decides whether an older or newer box may read it. Read it before you change a stored file or a message shape. A test (`box/crates/kuvo_store/tests/storage.rs`) and the compatibility checks (`protocol/conformance/compat/current-checks.mjs`) read the family names in the first table, so keep that table's first column exact and in order, and keep the two table headings below as they are.

How each file grows, how large one gets and what ends it is in [What Kuvo keeps](kept-files.md): a new file needs its line there before a test build writes it.

Scope: the computer's Kuvo home, external backup storage and the box's public protocol. A build string, ID, timestamp, revision, cursor or encryption algorithm is not a schema version.

How to read the "Rule" column:

- **v1 / v2** (versioned): the file carries its own marker. The reader checks it before using the bytes, refuses an unknown version and leaves those bytes untouched. Writers add the marker as an additive field, so the previous release still reads the file.
- **Folder**: no marker of its own. Only the folder layout version (below) covers it. Readers pick known fields and ignore the rest.
- **External**: another program owns the bytes (engine, provider, Chromium, OpenSSH, the OS). Kuvo does not version them.

What a later Kuvo tells (an answer to an app, a line of a followed list, what another computer tells of itself) is read by `kuvo_protocol::later`: fields this version doesn't know are dropped, and a value it can't read goes with the nearest thing that can do without it, so one row never takes its list along. It's logged once per kind, by its place and never by what it said. A request that says something unknown is refused. Mail between computers that asks for something in a form this version can't read isn't acted on, and that's logged too: its sender keeps it until it's answered or no longer wanted, so it's read once this computer is updated. A view of another computer's group chats isn't kept: it's asked for anew.

## Stored formats

| Family | Where | Rule |
| --- | --- | --- |
| Link state | `run/setup.db`, `run/setup.head`, `run/link.json` | SQLite schema 3 and a 32-byte receipt. The JSON file is complete at v1 during the first trial and small at v2 after confirmation. See [the setup database](#the-setup-database). The optional `marketplaceHead` holds the setup ID, epoch and advertised revision pending a file download. The reader adopts the legacy shape and checks the version before changing it. `marketplaceKept` names the larger skills a member holds for a main that lost them; older versions ignore it. `primaryBotAdoption` on the main computer that decided an existing setup's Chief holds its `{setup, id}` to make, retried at each start until its receipt; older versions ignore it. `removalsUnheard` on the main holds a removed computer's key and until when it stays connected for it, as that one may not have heard yet that it's done; older versions ignore it. `removalsLeft` on the main holds what it left with the relay for a removed computer, `{key: {operation, wipe, epoch, until}}`, until that one is done with it; an older version ignores it and tells that computer itself. A removal in the accepted membership has when it was made (`at`), and one without holds for a year from when it was left. `localUnlink` on a removed computer has `left: true` where it came through the relay; an older version tells its old main alone that it's done. Its `until` ends that, a day after it let go; an older version goes on for as long as it takes. `laterMain` on a member holds `{setup, term, at}`: the latest turn it was told of whose main it can't place, for which it doesn't take over for 30 days; gone once it follows that turn or a later one, and older versions ignore it. `vaultListLater` on the main holds the number of a Vault list it signed and doesn't know of any more, as a member has it, until it has signed above that; older versions ignore it. `removalsUntold` holds the computers (`{key: {operation, wipe, at}}`) and paired devices (`{key, pairing}`) removed in this `setup` that the main's list still has, as it took over from an older copy, until its list says so; `changesUntold` the other settings it doesn't know of, `{setup, since, kinds: {kind: {field: {was, now, from}}}}` with `was` a fingerprint (or `deleted`) and `from`, for a value that changes as a whole, its `sequence`, until it has them or changed them itself, or didn't take them in ten times, and 30 days at most. Older versions ignore both. `changesTaken` on the main computer holds the number (`at`) of the last change taken from each computer for each value it can change, `{key: {instructions, "instructions.import", queueUse, subagents, "name:<key>"}}`, written with the value and removed with the computer; older versions keep it unread and take changes in the order they arrive. The usage switch keeps its own in the shared `setupAnalytics` (`taken`, by computer, and `by`, whose choice it has); older versions skip both and drop them when they change the switch, and a pending "off" then goes by `revision` again. `instructionsBrought` is the text a computer had of its own as it joined, until the main has taken it. `subagentsBrought` says that the subagents on their way to the main (`run/subagents-import-v1.json`) were brought along on joining. `setupsLedAlone` holds the last eight setups it led alone, `[[setup, its key there]]`, for the Vault. Older versions ignore both, and keep both. |
| Custom integration keys | Marketplace installations in signed setup data or `box/marketplace/standalone-v1.json` | Only when all computers advertise `marketplace.vault-key`. The new `vault` auth mode requires `vault_header` (item ID, header name and bearer flag) and installation UUID. Earlier validators reject the unknown auth mode. No key value travels with the installation. |
| Signed documents | `run/setup.db` documents, leadership history, `run/setup-checkpoints/<hash>.json`, signed exports | Signed v1, `n` orders revisions. See [checkpoint preservation](#rules-for-readers-and-receipts). Marketplace `skillFiles: 1` uses `@length` in place of inline base64 and verified raw files at `box/marketplace/skill-files-v1/<sha256>` (also for standalone-v1). Only capable peers receive references. Released peers receive bounded inline copies and ignore the additive `inlineSkillFiles: true` marker identifying a copy with all omissions listed. A GitHub skill over 160 files or 3 MiB is written as `origin: folder` with an additive `githubSource`, which released peers skip. See [Skills](skills.md). Local and wire readers check the version before trusting the signed bytes. A checkpoint manifest's additive `introduced` carries the signed `peers` lists that named an added computer (16 lists and 32 KB at most, one more only where somebody was added since the last); older versions ignore it, pass it on with the envelope and write none themselves, and the next main takes them from the last checkpoint that has them. Later layouts add leadership certificates, standby delegation (`run/setup-lease.json`, `setup-takeover.json`) and the signed shared-save proposal and receipt. Signed shared values include `setupPrimaryBot` (the setup's once-only Chief, written by the main alone: `{setup, id}`, or `{setup, settled: true}` when a computer reported a deleted one) and `setupPrimaryBotReports` (each computer's key to `{welcomed, id?}` or `{welcomed, settled: true}`: what its own disk shows of the setup's Chief, sent to the main as a setup edit only by the computer itself). Earlier readers skip both kinds, the main omits them from direct replicas for peers without `primaryBot`, and a member reports only to a main that advertises it. |
| Phone trust and sync | `run/phone-trust.json` | Folder. The signed membership and phone lists inside are v1. In both, a device's `by` is the key of the computer that let the app in, additive. Older boxes keep it and pass it on but don't read it, and make rows without it, which a newer member takes as they do. A newer main drops a row without it, or whose computer isn't in the setup, once, and the app pairs again with its own computer. |
| Setup discovery and welcome | `run/setup-card.json`, `run/welcomed.json`, `box/whats-new.json` | v1. A card with a future version refuses discovery, so it is never mistaken for an empty computer. `box/whats-new.json` is one value, unversioned: `seen`, the version What’s New was last shown for on this computer or taken as seen. It’s never sent to another computer and never moves back. Missing on a home an earlier version ran, What’s New is due; damaged, nothing is said and it’s written again. Betas before 0.8.0 also wrote `notes`, which is ignored and dropped. They shared what was seen as `setupWhatsNewSeen` in the setup’s values: kept there as any kind this version doesn’t know, and read by nothing. |
| Mac link and remembered machines | `run/mac-link.json`, `machines.json`, legacy `phone-link.json` | Folder. Readers default missing settings and accept legacy connection fields; the top-level machine array is shared with legacy desktop writers. |
| Peer directory and reach | `run/{agents,mac-agents,peer-agents,peer-reach,peer-reach-checked,reach-again}.json`, `run/peers/<key>/` | Folder. The authenticated exchange is v1; the on-disk rosters and caches are unmarked. What a computer says of its agents is a line in `run/peer-agents-changes.jsonl` (from its entry before to the one now, each by its digest) until `peer-agents.json` is written whole again: for a computer that's new or has been able to do something else for five minutes, at 256 KB of changes, and after six hours. An earlier Kuvo reads the whole file alone and asks for what it missed; a line that doesn't start from what the file has is passed over. `run/agents-told.jsonl` (what this computer last told of its agents, and to whom at which revision) and `run/peers/<key>/agents-told.jsonl` (the same as that computer told it) let the first announcement after a restart say only what changed: a line is the whole text or what changed from the line before, and the file starts again at 256 KB. Without them, or in an earlier Kuvo, which doesn't read them, it goes whole. The `reads/` cache holds up to 128 format-1 pages and marks per computer. Only matching generations are shown. Private `pictures-v1/` copies use hashed conversation and URI names. A full file or attachment tile holds just its bytes. A chat thumbnail ends with the original SHA-256, width and height (u32), byte count (u64), all integers big endian, and a SHA-256 over the preceding bytes. Unknown versions and damaged copies are disposable. Only the owner can confirm a copy. Removing a conversation retires its pictures. Leaving the setup retires that computer’s cached directory. A computer's optional `updater` (what its updater is doing) is additive: readers without it drop it, and its absence means it isn't known. |
| Add, reinstall and seed | `run/{adding,keep-up,machine-helper-job,seeded}.json`, `updates/installed.json` | Folder. Launch scripts, helper and staged installer share these journals and the installed-release receipt, each with its own reader. `adding.json` (adding over SSH, gone) is no longer read. |
| Computer enrollment history | membership and its `run/setup.db` projection | Layout-versioned. Ordered computer records, setup-scoped fingerprints, previous membership keys and retired signing keys replicate through accepted setup backups. Re-enrolling makes fresh keys and never restores a retired credential. An open invitation (`installerInvites`) has an optional `approved`, whom it lets in; the main refuses one without it, and older releases ignore it. |
| Computer removal delivery | accepted membership; wipe journal and acknowledgements in `run/setup.db`; `run/wipe-preparation/` | Layout-versioned. Delivery uses a fresh challenge and the current primary's signed instruction. Journals and acknowledgements are machine-local; only the operation and choice hash of a pending preparation replicate. Private preparation journals stay out of backups. Removing Kuvo from the computer itself notes what it still has to forget outside the folder in `~/.kuvo-code-removal-receipts/removal-going.json` (v1, additive: names and paths, never a key), beside the `erase-removal-*` folder it deletes. A Kuvo that finishes one that was cut short reads the fields it knows, and what the folder still names where there's no note (before 0.8). |
| Retained work after unlink | `releasedWork`, `releasedDatabaseWork`, `releasedScopedWork` in `run/setup.db` | Machine-local. A projection rewrite while becoming standalone must not mark the computer occupied. Older boxes keep reading the historical hashes. |
| Encrypted backup archives | disk `kuvo-backups/<source>/<point>.kuvo`; SSH `~/.kuvo-backups/<source>/<point>.kuvo`; relay `~/.kuvo-backups/relay/<setup>/<owner>/<source>/<point>.kuvo` | `KUVO backup 1` magic, authenticated with source and point. The source owns its archives and a deposit can outlive the box's removal. A relay receiver holds only ciphertext under accepted membership. Nothing makes or restores one any more: only a point an accepted removal relies on is still read, from a disk. |
| Relay backup upload reservations | `~/.kuvo-backups/relay/<setup>/<owner>/{.upload.json,.upload.partial}` | v1, read with validated unmarked v0. The receiver writes it under its store lock. Unsupported versions are preserved and block allocations that cannot count their size; published archives stay servable after a rollback. No current version receives them. |
| Offline edit proposals and recovery | `run/owned-data/edit-{outbox,snapshots}/`, `run/settings-not-taken.json` | One format-1 record family each (layout 7). Pending drafts and recovery text are local, cached owner views are replaceable. Accepted history and receipts travel with the items, `bot.json` and signed setup entries. The file is format 1 too: `rows` of `{at, kind, field, value}`, the last 20 settings changed here as the main computer that aren't the setup's, as the next main's stayed. It stays on this computer, for the person; one of another format is moved to `run/settings-not-taken-earlier.json`. |
| Work Queue | `run/work-queue/queue.db{,-wal,-shm}`, `run/work-queue/queue.kept`, `run/work-queue/refused/` | SQLite, `user_version` 2: an item's notes, history and other lists have a row for each entry. Version 1 (0.8.0-beta.104) had each item as one text, and is taken on in one transaction when the Work Queue is first opened, which is after the update is confirmed; an item that can't be read, a full disk or a cut leaves it as it was, and the Work Queue says it can't be read. A newer version closes only the Work Queue, and leaves the file as it is. The running Kuvo is its only writer; setup reads it as it was last saved. One change is one transaction: the items, their history and links, its receipt and the count of the main's changes. See [the Work Queue's database](#the-work-queues-database). A permanently refused waiting write is kept as a readable file in `refused/`. |
| Managed attachment files | `run/work-queue/files/`, session attachments, `agents/attachment-uses.sqlite`, `run/owned-data/outgoing/<operation>/<sha256>/<name>`, `run/owned-data/incoming/<sha256>/` | External. Byte streams; type, name, hash and size live in the owning item, transfer manifest or waiting draft (`run/owned-data/outbox/`, `kept: {id, size, mime}`). `outgoing` holds the files of messages to another computer until it has them; one without its draft is cleared as the box starts. `incoming` holds the parts of one on its way here, and goes when it's whole, or a week after its last part. An older box sends such a draft without its files, which its owner refuses, so it stays in the chat as not sent. `agents/attachment-uses.sqlite` (`user_version` 1) says whose files each conversation names, with its transcript's stamp then, so that a deletion reads only those that changed since. It holds IDs only, is made of the conversations, and one that's missing, damaged or of another version is made again. A file with content that's here already is written as its clone where the disk can (`kuvo_store::once`): each is a file of its own to every version. |
| Engine database | `data/opencode/opencode*.db{,-wal,-shm}`, `data/opencode-migration/{private,working}.db`, `data/opencode-migration/kept*.db` | External. The engine owns it and its migration history. Used until OpenCode's one-time move to the person's own database (`data/opencode-native-migration.json`, version 1, says `complete`). From 0.8.0 on, `data/opencode/opencode.db` and the move's two copies go a day after the move, once the update is confirmed, no old program runs and everything in them was found in today's database. A release before 0.8.0 reads them only before its own move, so none needs them afterwards. Their readers (`legacy_opencode_database`, `mcp_oauth/opencode.rs`, `opencode/{migration,old_store}.rs`) can go in the first release that no longer updates from one before 0.8.0. What today's database lacks is kept in `kept*.db`: SQLite, `user_version` 1, private (0600), written once and never changed, with rows of the engine's own tables as they were (sign-ins the move left behind, saved permissions, conversations that differ and their projects). Nothing reads it, and other releases leave it where it is. A leaving person's sign-ins are cleared from it. |
| Messages | `run/messages/messages.db{,-wal,-shm}` | SQLite, `user_version` 1; a newer version is refused and left as it is. One row for each message from when it's accepted, for each conversation's line and for each thing already done. The running Kuvo is its only writer. See [the messages' database](#the-messages-database). |
| Conversation metadata and queue | `run/messages/messages.db`, `run/typed-sent.json`, agent session data | Folder, plus v1 on carry/scan/typed-send receipts and bridge session metadata. A conversation's queue is in [the messages' database](#the-messages-database). The bridge that 0.7.2 and beta.1 come through keeps it in `run/queues.json` and `run/waiting/`, which are taken in at the start and removed once the update is confirmed (`messages/bridge_queue.rs`; also where only one of them is left). A queue's limit details (`limitStop` account, model, tries), `probes`, `waitsForYou`, `stopped` (when it was last stopped) and `stoppedBy` (whose stop that was, and `turns`, any of which may have begun the turn it ended, and `over` once the queue was let go; only while its `at` is `stopped`'s) are additive: an older box keeps them and shows the queue as paused, with Resume. Who holds a paused queue is `heldBy` (`person`, `lead`, `failure`, `limit`, `signIn`, `age`, or `unknown`, which only the person resumes), saved with the `paused` that older boxes and the agents' lines read. A queue keeps one prerequisite, independent of a pause by the person or lead. Resume uncovers that prerequisite. `afterSignIn` keeps the batch in order through edits, moves and other pauses until the last handoff. The optional `modelWait` holds an unfinished account read (`checking`), a first model choice (`first`), a completed sign-in awaiting model discovery (`plan` with the previous model, chosen provider and start time), or a limit covered by a separate pause (`limit`, so a rollback cannot release it at reset). An open login page stays in memory. A reader of the earlier development format discards any unconfirmed choice and keeps its original wait. The sign-in digest stays on the source. A live attempt to switch accounts blocks a move, and waiting work needs a receiver that supports `sign-in.waits`. A paused queue rewritten by beta 105 as `unknown` with a retained sign-in or model wait takes back its sign-in owner. A person’s explicit pause wins. The optional `signInStop` identifies the local account slot, side, first step, reason, time, optional bot name, notice receipt and digest of a rejected login. It expires with the wait. The optional local `refusals` record keeps the provider, an account digest when known and the first and last refusal times across a retry. Older versions preserve it. It ends on success, a completed sign-in, an account change, an explicit retry or deletion. The separate optional `interruptedAt` holds the refused turn’s end time across account changes until a later turn starts or the person cancels the continuation. A reader checks the transcript before continuing because beta 105 can preserve that time after running a later message. A move carries only the waiting messages or the single continuation they replace. Earlier readers preserve the extra fields and show a manual pause. An older version's `userPaused` is read as `person`, also over a `heldBy` it left there, and isn't written any more. Transcripts are unmarked. An older one is an array (`agents/sessions/<id>/messages.json`), which nothing writes any more: a conversation that arrives from another computer comes as an array in its bundle and is kept as `messages-v1.sqlite`. From 0.8.0 on, once the update is confirmed, each is taken into its database in the background, compared message by message and removed (`session_store/arrays.rs`). One that differs (undone or edited since) stays, and isn't read while the database is there. Reading an array leaves it as it was. The readers of arrays can go in the first release that no longer updates or restores from one before 0.8.0, the importer once no computer sends a conversation as an array. An assistant text part can carry `questionID` and `questionStart` (the byte offset of the question within the part). Posted answer messages can carry `metadata.kuvo.questionAnswer` with the turn, question ID, tool call if any, who replied and the question and answer for each field. Older readers ignore these optional marks. Reading an older conversation never adds them to its saved rows. The additive SQLite table `continuity_v1` stores one derived summary with its inclusive message position. Triggers invalidate it on edits or removal within that prefix, including writes by older versions. Missing or unreadable summaries rebuild from messages. The v1 SQLite transcript's message bodies are authoritative for routine aliases. The disposable `message_alias` index keeps the old `alias` and `message` columns and keys each alias by transcript position. Triggers follow every writer, including older versions. A missing or single-owner index rebuilds in pages on writer opens. Each page and its cursor commit together in `message_alias_build` and `message_alias_progress`. Triggers keep staged rows current between pages. Readers use the bodies until the complete index replaces the old one atomically. Older readers either scan the bodies or look up the same alias column. Each provider slot in `agent.json` may keep a `lastContext` reading keyed to its seen message. Older versions ignore unknown additions. `agent.json` may also keep `earlierThreads`: the provider slot and native ID of each native conversation a slot stopped naming (a fresh start, an undo), oldest first. Only deleting the conversation and checking whether another one uses a native ID read it; an entry whose agent or account isn't known removes nothing, and still keeps the native conversation with that ID when another conversation is deleted. A list that can't be read removes no earlier one, and keeps every other conversation's native files while it's there. It is additive: older versions ignore and keep it. It stays on the computer that made it, so a move and a restore drop it. An optional `metadata.kuvo.waitsForModel` on a session without a model restores its initial wait on startup. An older reader ignores it and a selected model always takes precedence. The optional session header field `time.replied` (Unix milliseconds) is where the last turn that answered the user ended, in a session another session started. Older readers ignore and keep it. Releases before it wrote a header flag `userFollows`, which nothing reads. The optional session header field `firstMessageTitleHash` identifies a provisional title by its SHA-256 digest. Older versions ignore it. An agent title can replace the provisional one only while the digest still matches, so a rename on an older version wins too. The optional inbox metadata field `kuvo.routineDeferredUntil` gives a small-model deferral its final deadline in Unix milliseconds. Older versions ignore it and keep the news for the next prompt. Older deferred watch results carry no proof of which ones the agent already saw, so they still wait for a prompt. The additive native completion admission IDs in `agent.json` fence retries even once the routine inbox aggregates or removes their messages. An additive `editHold` flag on a waiting message (in the queue or an agent's line) holds it while its edit is open, with an additive `editLease` deadline renewed by the open editor; older readers ignore both, an edit's cancel or save clears them, and a lapsed lease or a restart releases the hold. Admitted Claude completions move out of the holder’s pending journal into separate work-hold metadata; older readers ignore the hold but the inbox message is already durable. Codex holder checkpoints can keep open question IDs (`openCards`) and the current native turn’s start (`nativeFrom`) while routine news runs. Earlier readers ignore these fields. The existing `pendingAnswer` checkpoint also covers a routine continuation until Codex confirms it. The additive Codex checkpoint flag `postedQuestions` distinguishes turns that can finish with open questions. Earlier checkpoints keep their original answer handling. Each session’s `open-questions-v1/<message-id>.json` holds an unanswered question, turn and timestamp. An optional `child` names the subagent session that should receive the answer. Where answers go to the parent, an optional `caller` identifies the child that asked. Older readers ignore this directory. The existing message line, transcript and immutable ask replies take precedence over these records on recovery. Ask replies keep the v1 decision in `reply` and may carry an additive `permissionMessage` string beside it for a denial's words; older readers ignore it. A withdrawn permission has no decision. Only that case uses a v2 record with `withdrawn: true` in the same immutable slot. A rolled-back resident can show the request again but cannot replace that record or authorize the operation. An additive inbox field `questionTurn` identifies which turn asked so stopping another turn keeps the answer queued. Older readers preserve it. An incompatible card format needs a new directory. A waiting message's `steerReceipt` can carry two additive marks while it’s with the turn under way: `underWay` (given to that turn, so nobody settles it or takes it back meanwhile) and `taken` (the agent has it and hasn’t read it yet). The turn writes its row where the agent reads it, or as the turn ends. Older versions ignore both, settle the message by its receipt as any other, and show it once. They left a row with `steerPending` in the transcript before the agent took the message, which is still read. What waits for an agent (`inbox` and what goes with it: `cancelledPromptHandoffs`, `starting`, `unreadInputs`) is in [the messages' database](#the-messages-database); below, `agent.json` has it only where a release before that wrote it, while an update is on trial, and in a conversation's bundle on its way to another computer. `agent.json` may keep `starting`: the message its turn starts with, from when it left the inbox until its agent has it. A restart in between puts it back at the front of the inbox. That one, and a waiting message, can carry `starts` (picked to begin a turn: the `agent` it goes to once known, and `handed`, the IDs it went to it under): its row can be in the conversation though no agent has it, so having a row doesn’t count as sent. Both are additive: older versions ignore them, and show such a message as sent. It may keep `switching`: the `turn` under way and the `model` it was put on, which that turn goes on with once the step it’s at is done. It counts for that turn only, so one left there does nothing; older versions keep it and don’t read it, and the turn then ends on its own model. The row that marks where such a turn goes on is a `nativeAttempt` notice as after a lost process, with an additive `switched` mark. A subagent’s `agent.json` may keep `unreadInputs`: messages its turns took and never read, in its conversation already and given again to its next turn, until it reads them. What Undo notes of each message is [in the conversation’s database](#what-undo-notes-of-a-conversation). A note can carry `unsure`: what the files were as its agent read it isn’t known, so it isn’t undone to with them, while the messages before it can be. Older versions ignore both; for a note without a `before` tree they don’t offer the messages before it either. A note can also carry `others` (files someone else changed last), and `after` and `until` (the tree as its turn ended, and when). A staged Undo adds `revertTo` (each file it put back, and from which tree) beside `revertFiles`, and an edit that left files keeps what it said of them in `editResendLeft`. A bot's conversation also has the same notes for its memory, whose `before` and `after` name lists in the conversation's `memory/` folder: each file there is named by the SHA-256 of what's in it, and removed once no note of the last week needs it. Older versions ignore both and leave the bot's memory as it is. Older versions ignore these and put back every file of `files` from `before`. A session header's `metadata.kuvo` keeps how it approves: `approval` (what it's set to), `applied` (what its `permissions` were made for) and `held` (the rules that hold it back and aren't from the computer's settings: what it brought from its lead's computer, and what else it had when its rules were made). `held` has what's never allowed and, additively, what's asked about; an older version reads only the first of them. Every waiting message and user row can carry the additive `metadata.kuvo.person`: whether the person wrote it, set by the computer that took it. Older versions ignore and keep it. One without it (from before, or taken by an older version) is read by its text and its other marks. A subagent conversation's `sent-answers-v1/<message-id>.json` notes an answer to one of its questions before each send (when, a digest of its words, the ID it went with, and whether the agent turned it down), and is removed once its transcript has the answer. Older readers ignore this directory. |
| Coding agent native storage | `agents/` native homes and instances: provider auth, Claude/Codex JSONL, Cursor chats, Antigravity SQLite/Protobuf | External. Kuvo reads what it understands and leaves native migration to the provider. Kuvo's Antigravity skill copies retain their 64-byte delivery stamp. Older versions ignore the additive v1 file list in `.kuvo-delivered-files.json`. An unknown version leaves the copy untouched. Grok Build's SDK keeps each conversation in a folder of its own, `agents/cursor/sessions/<conversation>/{store,data,state}` (an added account's in that account's folder), which goes with the conversation (`cursor/folders.rs`). A conversation goes on with its saved agent only while `cursorFolderAgent` in its `agent.json` slot names the same one as `cursorAgent`; otherwise a fresh agent is given the conversation. Older versions ignore that mark and use the store and data folder all conversations shared (`agents/cursor/{agents,data}`). Those are left as they were while the update is on trial, then removed once no worker from before runs. Kuvo keeps local deletion receipts in `agents/native-removals/*.json` (v1), one per thread. The name is a SHA-256 digest of the JSON. It holds `formatVersion`, the session, provider with account, native ID and, for default Claude only, the project directory when known. Receipts begin under `agents/native-removals/retiring/<session>/`. Moving the session folder there as `session` commits deletion. Recovery publishes the receipts before removing that folder, or cancels the preparations if the rename never happened. Only published receipts can remove native files. Maintenance reads the owners once per pass and checks account paths again. A returning session, a removed account, another owner or 30 days since the receipt was written cancels it without deleting the transcript. Older versions ignore the receipts. Unreadable and newer receipts stay. |
| Letters, receipts and calls | `run/outbox/`, `run/{letters-seen,refusals,told,served,sent,rows}.json`, `run/work-queue/{acted.json,forward/}` | Folder. A request to another computer that isn't about the Work Queue (Marketplace, Library, a conversation's archive or waiting messages) keeps its note in `run/work-queue/forward/<id>.json` on the computer that asks, and its receipt in `run/work-queue/acted.json` on the one that answers (both v1), beside `queue.db` so they work while that is opening or can't be read. A receipt goes once its `until` has passed, never sooner. They stay on their computer. Letter IDs and timestamps give deduplication and replay protection; the exchange is peer-mail v1, a long letter in `letterPart`s only to a box announcing `letters.parts`. What tells a message that's sent again is in [the messages' database](#the-messages-database) (`done`). Beta only, and gone before 0.8.0 is out: `run/{draft,prompt}-receipts/<hash of conversation and message>.json` (v1), whole while an update is on trial, taken in after it. |
| Pending work and work status | `run/work/work.db`, `run/work/background/<place>.<session>.json`, `run/{asks,answers,awaited,decided,homes,oversight,reviews,started-elsewhere,stopped,unanswering}.json`, session notes; `run/vault-asks.json`; `run/notices/{told,failures}.json`, `box/vault/copy-intents-v1/`, `run/work/{asks,stalls}.json` | Folder. Shell and helper readers also read some of these. `run/work/asks.json` keeps what tools ask before they act (a project, a limit reset) with `late: true`, since the tool has returned; a version before that leaves out resets and still tells a project’s answer. The optional `why` is the asker’s explanation for the card. The optional `child` identifies the subagent that asked. Older readers ignore both. `run/work/stalls.json` maps each stalled session to its stall (`reason`, `since`, `at`, `words`, `warning`, optional `command` and `commandId`) for the session list; the box writes it afresh as it starts, readers ignore unknown fields and a missing `warning` is false. `run/work/work.db` holds lists that grow with the work, each a table of rows (`part`, `key`, `place`, `json`) that reads as one document and saves only the rows that changed (`kuvo_store::work`): `told`, and `worktree` (Projects and worktrees). 0.7.2 and the betas kept each in a file of its own (`run/work/told.json`, `box/worktrees.json`), taken in once, and again only where that version ran and changed it since (then only what it changed counts), and removed once the update can't go back. `run/work/background/` has a file for each session with something running, with only the session that changed written, true only while the box is up: it starts empty. `told` keeps, for each session while it's here, what its starter was told. Its optional `through` (the turn's end everything up to was dealt with) says what's news, and its optional `open` is a request told of with something still running, or as failed, and still to finish. An older version drops both and may tell that request once more. Its optional `askHandedOn` (ask IDs, the latest 40) are the asks its starter is done with unanswered, the person’s from then on: an older version drops them and goes by its own minute. For the same 20 asks as `askNews`, `askReminder` holds the second message ID and `askLetters` the current peer, letter and turn status for a starter elsewhere. A batch starting with an ask waits in `told.askBatches` by starter until sent or dropped. A waiting ask line with `reminder` is its second delivery. On the starter’s computer, `askTurns` keeps the peer, session, starter and prompt by letter until the turn ends or can’t run and its receipt is queued. Older readers ignore these fields. Older versions also kept only the latest 400 sessions: `allKept` says since when none was let go of (`from`), and holds only while its `since` is the file's own, which an older version moves on without it. `run/work/wakes.json` keeps each line until its message is known to be there, with the message's id in `tried`; its optional `reports` say what's to be noted in `told` of each report, finished as the box starts, and its optional `ended` when each line's session ended, so one that's a week old is dropped (without it, when `told` last told of that session, else `since`). `tried` has the time it was first sent (`at`; 0 where an older version sent it). Older versions ignore them. A letter in `run/outbox/sending` that's made of such news has it in `news` (`text`, optional `ended`), which stays on this computer; an older version sends its `text` as it is. Empty markers in `run/agents/plan-refusals/` record a refused plan by the SHA-256 of its provider ID on this computer. Older versions ignore them. Older boxes ignore failures.json, which stores only digests of reported failures. Vault requests carry version 1 while all are bots’, version 2 while one is a conversation’s own (no `bot`), and version 3 while one is to save something (`kind: "save"`); a version before that reports them as unread. `words`, a keyed mark of what the agent wrote, is optional. A reader refuses a field it doesn’t know, so any further one needs a new version. A damaged or newer journal is reported as unread and left untouched. Writers hold `run/vault-asks.lock` and refuse to replace a journal whose bytes differ from the last successful load or save. Restored requests confer no consent and delivered messages contain no secret values. An interrupted Vault request save or Always decision uses the existing informational answer. Kuvo records it before the grant can be sent or kept for retry. The optional `inlineKey` flag travels only to a main with `vault.request-key`. Its sealed intent sets `before` to the new revision so even older readers can only settle a published copy. |
| macOS permission requests | `run/mac-asks/*.json` | v1, one `mac_<id>` per waiting conversation and permission, one decision by permission. The optional `child` identifies the subagent that asked. Older readers ignore it. Unknown versions are skipped. Kuvo retries delivery to unavailable conversations for up to a day after the decision. Not Now quiets that permission for a day or until Kuvo sees it allowed. |
| Proposals waiting on the person | `run/proposals/{prp,und,wait}_*.json`, `run/undone/<session>.json` | v1, one file each: what an agent proposes (a skill, a setting, a bot, a move, a report) with its kind's own `payload`, until the person answers or three days have passed. An optional `child` identifies the subagent that proposed it. The optional `applying` flag prevents withdrawal across a restart while the result of an approval is unknown. Older readers ignore these fields. A direct move begins as an answered and delivered proposal. Its optional move ticket, choices and next step end with that move. The source journal keeps the ticket as its id, the destination name and the cut turn until settlement. The next step travels in the existing queue format. Earlier versions ignore these extra fields. A declined or unanswered one (`answered.left`) is kept a month, to open again. With `answered.then` it's kept until what was said yes to is over: `goes_on` is followed to its end, and `begins` is only begun once its conversation has the answer (a move that takes the conversation away); with `next_turn` nobody is woken and its agent reads it with its next message. All of a conversation's go when it's deleted, a bot's when the bot is. A `wait_` file holds the request ids of a change awaiting its owner, for up to a month on the same cleanup schedule as Undo. Confirmation renames it to `und_`. An `und_` file is the same record for a change an agent made to a bot at once: how to undo it, for a month. `run/undone/<session>.json` (v1) holds what an Undo or Edit of messages takes back with them: those records, a bot's memory files and its wake-ups, as they were on both sides. It's written before anything changes and removed once Redo, the next message or the edit has settled it, also at the next start; one of an unknown version, or damaged, is put aside as `<session>.unread`, and what it names stays as it is. A version it doesn't know, or a damaged file, is left untouched and not shown. |
| Bot metadata and edits | `bots/<id>/{bot,settings,kit,job,import-link}.json`, `run/{bots-held-taken,bots-left,deleted-there,edited}.json`, `run/bots-made/<id>` | An empty `run/bots-made/<id>` says a bot an agent proposed was made here, so a repeated Create doesn't make it again; an older box ignores it. `bot.json` and the kit carry `kuvo:1`. An old `takesWorkFrom` in bot.json is kept and read by nothing: a computer from before 0.8.0-beta.104 still goes by it. Optional `primaryNamed` says a former Chief kept after joining a setup was already considered for its computer's name, so it's asked once, and that it's no setup's Chief any more. Optional `jobEditedBy` (`name`, `at`) names the bot that last changed the job, and counts only while `at` is the time `edited` has for it. Optional `startingJob` marks a new bot made with a job (true) or without one (false). It is absent on older bots and Chief. The first job on an empty bot or clearing a starting job removes it. The transcript determines which messages qualify, so no counter is kept. Older readers ignore it. Optional `jobAgreed` (`details`, `left`) is the job the person last had a say in while agents change it, and counts only while `left` is the digest of the job as it is. Chief's job is kept behind the role an older Kuvo reads there (`KEPT_ROLE` in `bots/primary.rs`), whose text never changes. Optional `provisionalName` is what one made without a name is called until it names itself, and counts only while `name` is still that. Optional `firstWork` marks one an agent proposed, with the start of its first answer once there is one (`result`): its card shows it. Optional `freeModel` (`id`, `name`, `learns`) in Chief's is the model he was given for want of an agent, and counts only while `model` is still that one. Optional `material` is what the bot is made of (`plush`, `sticker`, `matrix`, `yarn`, or a word of a newer version; none is flat colour). A version that doesn't know the word, as those up to 0.8.0-beta.107 don't know `yarn`, draws the bot flat. It's beside `look` and not in it, as versions up to 0.8.0-beta.105 write `look` anew with its other three parts. Optional `paint`, beside it for the same reason, is a color versions up to 0.8.0-beta.106 don't know (`black`, `white`); `look` then says `graphite`, which they show, and it counts only while `look` still does. Older computers ignore and keep them. The edit and spool state is unmarked and merges by field timestamps. The import link is folder-versioned. Its optional `wake_stamps` holds digests of the source identity, routine and saved wake-up per imported wake ID. Older releases ignore this map and can drop it on re-import. |
| Bot text and ownership markers | `bots/<id>/{MEMORY.md,memory/,memory-brought,memory-sort,memory-tidied,memory-copies/,notes.md,session,directory,via}`, workspace, skills; `trash/notes/<id>/{<note>.md,removed.json}` | Folder. User Markdown and workspace files are external: the user and their tools own those bytes. A note removed on its bot's page is moved to the trash as it is; `removed.json` beside it carries `kuvo:1` (the bot, the note, when, its items of `MEMORY.md`). One of another version is neither put back nor swept; the rest are swept 30 days after. `memory-tidied` carries `kuvo:1`; while it is another version, the bot isn't asked to tidy its memory. `memory-copies/<ms>/` holds the memory's files as they were. An older box ignores both. |
| Wake-ups and watches | `wakes/wakes.db{,-wal,-shm}`, `wakes/{timezone,zoneinfo}`, `trash/**/wakes.json` | SQLite, `user_version` 1. A newer version closes only the wake-ups, and leaves the file as it is. The running Kuvo is its only writer; setup reads it as it was last saved. `wakes.json` is `formatVersion` 1, additive: all that a deleted bot or an ended conversation had, in the trash. One made or moved takes them along so too. A folder that brings those or the older files is taken in. One that waits for the person has no due time, and gets its time once they're back. See [the wake-ups' database](#the-wake-ups-database). |
| Whether the person is at a computer | `run/at-computer.json` | v1. The last word of this computer (`own`) and of each other one (`others`, by key): here, away or closed with since when, unknown, or no app, with the clock's seconds east of UTC. Never which app, what for or where. A newer version is left out and said again over the next connection. |
| Group chats and bridge delivery | `groups/<id>/{group,messages}.json` | `group.json` carries `kuvo:1`; the messages are unmarked. Only read, once, to make each [one of today’s](#group-chats). What 0.7.2 kept beside them to deliver between computers (`pending-memory.json`, `agents/{peer-memory,peer-turns,peer-outbox,peer-work}.json`, `groups/peer-*.json`) is read by nothing and left as it is. |
| Group chats | `group_chats/group_chats-1.sqlite{,-wal,-shm}`, `group_chats/earlier/*.json` | `user_version` 1; a newer one is refused, with words, and left as it is. One that’s damaged is kept beside a new one as `group_chats-1.damaged-<time>.sqlite`, and a notice says so. `earlier/` (`kuvo:1`) says what came along of each chat in `groups/`. The original host owns its group chat and each computer owns its mail. Both are backed up and held for review on restore. See [Group chats](#group-chats). |
| Projects and worktrees | `run/work/work.db` (`worktree`), `box/{projects,found-folders,folders,placements}.json`, `box/put-away/<id>/kept.json`, Git worktrees | v1. A worktree that's put away is a `restorable` record; its optional `id`, `at`, `bytes` and `aloneSince` (since when no session goes on in it: kept a week from then) are ignored by older readers, and `put-away/<id>/` holds what Git doesn't. With `privateObjects:true`, Kuvo stores the changes above the project's shared history in `box/put-away-git/<key>/objects/pack/`. The key is the SHA-256 of the native project path, a zero byte and the worktree's saved id (the SHA-256 of its former ref name for one without an id). Kuvo verifies and flushes the pack before publishing `saved.json` with `formatVersion:1`, `commit`, `head` and `bases`. Unknown versions stay untouched. The pack includes the worktree’s own commits up to the history shared with the project checkout or remote branches. A v1 reader excludes every commit in `bases` when importing, so `head` in the manifest names one shared base (the project checkout for unrelated histories). The checkout tip is the first snapshot parent and the `restorable` row’s `head`. Older v1 packs stopped at that tip and named it as the base. Each base reserves exactly `refs/kuvo/bases/<key>/<commit>` in the project. A sweep restores missing names while the commits still exist. Expiry removes only recorded names that still point directly at their saved commit. A fetch destination covering these names prevents put-away. The `moving` list keeps the older `away`, `gone` and `back` moves. A separate `recovering` list in the same transaction holds `saving`, `removing` and `resume`. Kuvo 0.8.0 preserves this field and can still recover other checkouts. It would block every missing checkout on an unknown move in `moving`. The optional `identity` identifies the actual folder and `contents` checks its files and staged entries before cleanup. Before removing a saved worktree’s registration, Kuvo also compares the live index to the snapshot’s staged tree. Changed or uncertain leftovers stay beside the checkout. A `resume` row reserves a temporary folder for rebuilding a missing checkout. Its `contents` identifies the original index and operation. Once `ready`, the same checkout can be published after a stop. Recovery keeps the copy separately if the registration or index changed. The original index, conflict stages and operation files stay in place. After the update trial, Kuvo imports a beta snapshot before removing the matching old ref and marking its row. Reads check both locations across a stop. Versions before private packs ignore the new fields and cannot restore a private pack on a manual downgrade. They can still expire the row and the files in `put-away/<id>/`. After the snapshot’s first two parents (HEAD and the staged version), further parents keep commits from the entire HEAD log, directly or through groups of at most 200 linked commits. An optional `ready:true` on a return in `moving` means its marked checkout is complete and can be moved into place after a restart. With no confirmation, recovery can remove a verified unchanged checkout. If someone edited it, Kuvo leaves it beside the restored worktree and releases the branch. A worktree's optional `mark` is also in the file `kuvo-worktree` of its own Git folder: only where both agree is it Kuvo's to put away. Its optional `takenOver` says that it got its mark later, so it's never surely Kuvo's. Its optional `named` is a digest of the worktree (or the id of what was kept) that the person agreed goes with its last session: only exactly that goes without being kept. `returned` keeps the records of what was kept of worktrees that are back, for a week. Rows and fields that can't be read are written back as they are. `kept.json` carries `formatVersion:1`; with an unknown version the worktree stays put away and says so. The project list checks its `version:1`; worktree records and first-seen paths write v1; the rehome folder list has a v1 header entry older readers skip. A project's optional `copyEnv` and `placedFrom` are ignored by older readers. Its optional `id` is random and its own on this computer (each computer's copy has another): given once, as a box first starts with a list that has none, kept while the project is edited, removed or added again. Its optional `earlier` holds the folders it was moved from, `{folder, until}` (ms), each once and the last 20: only a move adds to it, and it's never told to who lists projects. `placedFrom.id` and a placement's `sourceId` are the ID of the project it was put here from, on that computer, where that computer says it. Older readers keep all of these as they are, except `sourceId`, which is asked for again. `placements.json` (projects put here from another computer) carries `formatVersion:1`; a newer or damaged one is left untouched and nothing is placed until it's readable. The optional `placed.envFiles` holds local digests of shared configuration separately from working files. The optional `placed.keptEnv` names the files kept locally on the last refresh, or those that kept it from going in. `placed.files` says `deleted` of a committed file that's gone as it is on the source. The optional `placed.branches` holds where Kuvo left each branch it took the copy off; without it, one that was rewritten since counts as having commits made here. Older readers skip both fields. Without a digest, differing local files stay untouched. Older readers skip a placement's optional `sessions` and `pulling`. Kuvo preserves beta receipts inside a placement for older readers. It leaves the beta's separate history and staged files untouched. `box/packs/` (packs made for another computer, gone after a day) and `.kuvo-placing-<id>/` beside a reserved project folder (a first clone or copy being prepared and gathered on the same volume, with its moved marker; an update being written, with `writing.json` and the files it moved aside in `aside/<their digest>/`, to go on from after a restart; one with a `writing.json` that can't be read stays until nothing is aside) are working folders, never read across versions. `box/kept-files/<placement>/<n>/` holds the person's files that an update moved and that couldn't go back in their place, each under its path in the project: named in the placement's words while they're there, never deleted by Kuvo. Git owns the worktree layout. |
| Git preferences and backups | `box/git.json`, per-repository backup objects and refs | v1 migration record. Git objects and refs are external. Settings embedded in engine configuration follow its schema. |
| Artifacts | `artifacts/artifacts.db{,-wal,-shm}`, `artifacts/{copies,settings.json}`; the Library index and thumbnails | SQLite, `user_version` 1: a row for each file, one for each of its versions, and which conversations and bots it's from. A newer version closes only the artifacts, and leaves the file as it is. The running Kuvo is its only writer, and one change is one transaction. A copy is a plain file named by its hash, and goes once no version keeps it. `gone` in a file's row is since when it isn't there: 30 days later its last copy goes, unless it's pinned, was `shown` or a conversation names it. v1 on the storage budget and the Library log. Thumbnails are rebuilt from the files; content keeps its own format. Which conversations were read for the files they cite is in `artifacts/citations-v1.json` (each one's revision) and, for each start that found some changed, a line of only those in `citations-changes-v1.jsonl` (`null`: gone), until 64 KB are written into the whole file. An earlier Kuvo reads the whole file alone; a line that's missing or older only has a conversation read again. |
| Search database | `search-index/conversations.sqlite`, `search-index/sandbox-<key>.sqlite`, `session_search.sqlite` | The first is made of the conversations: each one's text and its trigrams (SQLite FTS5), for this computer's own search. `user_version` 1; one that's missing, damaged or of any other version is begun anew and made again in the background, so a release never reads another's. Only this user can read it, a deleted conversation's words are overwritten in it, and it's in no backup or export. Releases before it kept a JSON file for each conversation in `search/`, which goes once the new file is complete; an older box makes its own again. A personal computer keeps the same private, disposable index for a rented sandbox, also at `user_version` 1, with brief headers, row digests and one receipt for the committed revision and completeness. The optional `refused` table is added on open and holds only the ID and update time of each rejected conversation until it changes or is deleted. The rental can supply every row again. Removal, end of rental or confirmation from a replacement holder retires the database and its lock. The last file is external, Grok’s own. |
| Moves and handoffs | `run` move journals and receipts, archives, attachment bytes | v1 on ordinary move journals, outcomes, ownership receipts, routing hints and peer notices. The existing per-peer row store may hold one `moving` receipt. Its time renews a saved notice only when the digest matches. Earlier readers ignore this receipt. Project move journals alone use v2, from reservation through activation. Older computers leave the journal in place so only a reader that admits the files can finish the switch. Readers accept bundle manifests from v0 through v4. Writers use v1 for plain bundles, v2 with session notes, v3 with replay evidence and v4 for project trips. Tar and attachment bytes keep their external encodings. |
| Automatic conversation summaries | `box/conversation-compaction{,-bots,-sessions}.json`; optional `summarizeLimit` in `agents/sessions/<id>/session.json` | The three computer-owned settings are unmarked JSON token-count strings (legacy `"never"` is still read). The two new optional files each fall back to the unchanged legacy file, then 400000. Export includes them as portable computer settings; moving a conversation leaves them in place. The session computer owns its override in the additive v1 header, carried by both conversation moves and Export. Without the override the conversation follows the matching setting on its current computer. Older boxes ignore the new files and field. |
| Computer settings and local tools | `box/settings.db{,-wal,-shm}`, `box/settings-unreadable-<ms>.db{,-wal,-shm}`, `box/settings-next{,-draft}.db`, `box/.settings.lock`, `box/{pages,permissions,permissions-later,models,model-names,kuvo-updates}.json`, `box/asks-counted.json` (`kuvo:1`), `box/work-queue-preferences.json` (formatVersion 1), `box/marketplace/removed-here-v1/<id>`, `box/marketplace/off-here-v1/<id>`, `box/marketplace/refusals-v1/<id>`, `config/opencode/skills/**/.kuvo-local-skill`, `box/marketplace/restored-skills/<name>`, `trash/skills` | Mostly Folder. `settings.db` is SQLite, `user_version` 1; see [the settings' database](#the-settings-database). Its `approval` holds how new sessions start: `everywhere` (the setup's choice), `own` (this computer's, where it's another) and `last`, what they come to here, the one older versions read and write; a `last` that differs from both is this computer's own. `asks-counted.json` counts what the person was asked in the last eight days, by a command's kind, a website or a folder, never the whole command; it is never sent or backed up. A local skill marker blocks automatic sharing on this computer. Skill archives keep the original folder in the existing move record, with an empty key for local deletions. A missing managed flag means local. The restore receipt contains the last removal key applied here, so later edits survive repeated delivery. Older readers ignore the receipt and refuse automatic import of folders containing the hidden marker. Bundled bot words use a validated `kuvo:1`; other bundles follow the release. Refusal files hold only fixed non-secret words. `off-here-v1` names an integration turned off on this computer, by its installation; an older version ignores it, so the integration is on there, still signed in, until Kuvo is updated again. |
| Engine/plugin/MCP configuration | `config/opencode/`, `settings` in `box/settings.db`, `bin/{integrations,integrations-mac,mcp-catalog,bot-kit,bot-words}.json` | Kuvo's settings are taken once from legacy engine settings, and only shared ones are written for the engine when it starts. Engine, plugin and provider files are external. Integration settings stay out of backups: they can hold inline credentials and absolute paths. |
| Local fences and audit | sandbox allowed list, policy JSON, audit JSONL, Ask First decisions, broker receipts | Folder; the permission-helper process note carries `v:1`. Policy, audit and decision readers change together so a refusal can never weaken a guard. |
| Personalities | `bots/personalities.json`, legacy `personalities{,-removed}.json` | `kuvo:1`, gated on live writes and staged import. Edit versions and tombstones order merges. The wire document is signed v1. |
| Time zone | `time-zone.json` | `kuvo:1`; the parser declines an unknown marker. A change count orders accepted changes. |
| Choices for every computer | `setup-choices` and `choices-before` in `box/settings.db`; the signed `setupChoices` record in `run/setup.db` | The first holds what this computer and its setup last agreed on, saved in one go with the choices themselves, what's on its way (with the choice it replaces), noted before it's sent, and what was changed elsewhere. While it can't be read, this computer neither takes nor sends choices. The second keeps what was chosen here before the setup's choices counted here too, for the person. Each choice in the signed record is `{value, by, at}`; unknown ones are kept and passed on. How hard subagents and suggestions think (`subagentThinking`, `suggestionThinking`) is `provider/id#level`, and counts only while that model is the one picked, so a computer that knows of the model alone can change it. Older computers aren't sent the record and keep their own settings. |
| Last online with a group chat’s part | `run/group-chats-away.json` | Unversioned: `since`, in ms, when this computer last reached the others, and `online` where it still did then. Only there while it has a part of a chat on another; noted every ten minutes. One that can’t be read counts as missing. |
| Pinned bots and group chats | `pins` in `box/settings.db` | Each one's place by its id, or false once it was unpinned. Unknown ids and values stay. No pins are said while they can't be read. The signed `setupChoices` record carries each as a choice of its own (`pin:<id>`), which computers from before pins keep and pass on. |
| Vault key wrapper | `vault/key.json`, `vault/unlock.key` (32 raw bytes; Linux and Macs without Kuvo Helper) | `v:1`. An unknown version cannot unlock the key. Releases before `unlock.key` do not read it. |
| Vault integrity records | `vault/{items,grants}.json`, `vault/transaction-v1` | What earlier versions (up to 0.8.0-beta.104) kept [the Vault's records](#the-vaults-records) in; still written while an update is on trial. Signed envelope `v:2`; legacy plain JSON is still imported. `v:3` only says that `vault.db` has them now; every version before it refuses that. The generation counts integrity, not schema. Optional `integrationApprovals` contains digests of approved custom integrations. A nonempty list keeps the API key out of commands after uninstall. |
| Vault records | `vault/vault.db{,-wal,-shm}` | SQLite, `user_version` 1: a row for each item and each permission, never a value. A newer version is refused with words and left as it is, and so is one that's damaged or missing. One that's older than what was seen is refused while Kuvo runs, and on a Mac also after a restart. The running Kuvo is its only writer. See [the Vault's records](#the-vaults-records). |
| Vault values, activity and pause | `vault/values/`, `activity.jsonl`, `paused.json` | Activity lines write v1. The signed pause envelope is gated on `v:2` and accepts older ones. Sealed value files have their own encryption contract. |
| Vault list | `vault/lists/<setup>.db{,-wal,-shm}`, `vault/copy-batches-v1/` | SQLite, `user_version` 1, of the setup this computer is in. Never a value. One that can't be read is kept once as `<setup>.damaged` and asked for again. The setup's main signs what the list comes to (`vaultList` in the signed setup document); a change counts once its signature is there. See [the Vault's list](#the-vaults-list). A batch is sealed as a waiting change is, and goes once its items are kept. Drafts of writes that were stopped halfway go at the next start. |
| SSH trust and agent sockets | `known_hosts`, local agent sockets | External. OpenSSH owns them. |
| Sign-ins and integration credentials | managed account index and agent homes, `box/keys/`, integration key files, Mac Keychain | The accounts array has a v1 header older readers skip; ended sign-ins write v1 and refuse unsupported records before Disconnect. Provider stores and Keychain are external; key files are opaque. Private Kuvo Account sessions in `run/account/` use the folder version. The optional `recovered` flag keeps a replacement on its computer. Older readers ignore it. Rental enrollment uses `*.places.json`, imported from `*.enrolled.json` on upgrade as described under [rental enrollment](#rental-enrollment-during-account-handover). A missing `digest` in `*.rentals.json` means the next holder announcement needs a read. An empty `*.rentals.<hash>.asleep-v1` beside it records confirmed sleep for one live rental in that setup, keyed by rental ID and computer key. Waking or losing the rental removes it. Older versions ignore it. |
| Plan limits and usage readings | `agents/usage/` caches, `limits*.json`, `usage*.json`, call summaries | Folder. The peer exchange is v1. A count of resets has optional `read` and `knew`, and `accepted-limits-peers.json` an optional `resets_used` (account row, then computer, to its last sign of a used reset). |
| Cursor fallback cache | `agents/usage/cursor-history` | `version:1`. An unknown version is discarded and rebuilt. |
| Usage settings | `agents/usage/settings.json` | `kuvo:1`, gates opening and saving. Field stamps order merges. Explicit notice delivery choices travel separately in the signed `setupUsageNotices` record in `run/setup.db`. Older computers keep their existing switches. |
| Insights SQLite | `agents/usage/insights-2.sqlite{,-wal,-shm}` | `user_version` 1; other versions are refused. An older beta's `insights.sqlite` is neither read nor changed. Records older than 40 days fold into quarter-hour totals. [Insights origins](#insights-origins) describes the additive tables and rollback rules. Rollups are not re-priced or sent to other computers: a computer that joins later gets the others' records for 40 days only. `usage_priced` keeps the prices each model's usage was counted with, so a new price list prices again only the models it changes; the indexes `*_asks` find their usage. An older box ignores the table, keeps the indexes up and prices everything once after a rollback, as does this one after the next update. `insight_project` says which project a call was for: from `since` on (0 for the first), `session` was for `project` (its folder, never a worktree's), worked in `folder`, and `repository` is the project's first commit. `kind` is `project`, `chat`, `bot`, `none` (a folder no project holds) or `other` (one Kuvo runs for itself); a call whose session has no row isn't known. `since` is a quarter hour's start, so a rollup is always for one project. It stays on this computer, never in records other computers get, and an older box ignores it. `state` keeps `peer-whole/<computer>`, when all of that computer’s usage last came. Until a complete copy arrives, `peer-copy/<computer>` can hold the next daily check or continuation time in milliseconds. Older versions ignore the extra key. |
| Private feedback | `run/feedback/local.json` | Format 1. Local draft, retry key and random feedback-only rate limit identifier. No sync or backup. Refuse unknown versions without rewriting. |
| The machine Kuvo was set up on | `run/set-up-on.json` | v1. Written once, at the first start without one, and nothing reads it yet: a later version can tell with it that the folder is on another machine than it was set up on, and has to ask then, never block. `machine` is the HMAC-SHA-256, keyed with the random `salt`, of the number the system gives the machine (`kuvo_os::machine`), so the number itself is never kept. A copied Linux or Windows disk has the same number, and a reinstalled one another: it's a reason to ask, no proof. Left as it is whatever it says, never sent, logged, copied to another computer or backed up; a removal takes it. |
| Tray visibility | `run/tray.json` | v1. This computer’s tray or menu bar setting defaults to on. Unknown versions stay untouched. |
| Browser tabs | `run/pages.json` | A local array in tab order. Each object has `url` and optional `verifiedAddress`, `panel`, `panelTab`, `session`, `current`, `task`, `pinned` and `active`. Older readers ignore extra fields. Only an explicitly opened address or a known link matching the page gets `verifiedAddress: true`. Only these addresses can load. Legacy strings are skipped. For unverified records, including older objects and form results, personal tabs reopen blank and other tabs are omitted. No history, inputs or request bodies. |
| Deleted browser downloads | `run/deleted-downloads-v1.json`, `run/deleted-downloads/<id>` | Private copies for seven days. The completed-download key signs the random ID, original name, expiry and file stamp. Unverified entries cannot authorize Undo or removal. Older readers leave these files alone. |
| Browser profile | `browser/` Chromium data including `downloads/` and `in-progress/` (Chrome's own downloads until each completes and moves to `downloads/`; a completed one left there is moved at the next start, partials stay for Chrome to resume), `browser/completed-downloads-v1.json`, `run/browser-downloads-v1.key` | External profile and download bytes. Kuvo keeps the profile local and pins the browser build. For an agent download, `in-progress/<guid>.agent-v1.json` keeps the conversation and suggested name through interruption, until publication, refusal or cleanup of the partial. A resumed download checks current rules before publication. The local v1 list holds HMAC-SHA256 receipts over completed files’ identities, times, sizes and names, with a separate private 32-byte key. Older readers ignore both files. Missing or unmatched receipts never authorize deletion. |
| Browser history and settings | `history.json`, `visits.jsonl`, `clear-sites.json`, icons, `browser/zoom/site-<host>.json`; `browser` in `box/settings.db` | Folder. Icons are opaque image bytes. A zoom file is one site’s chosen zoom, on this computer only. |
| Desktop settings | `desktop/` preferences, remembered connections, macOS preferences | Folder. The macOS preferences container is external. `settings.json` holds only what was chosen (`chosenOnly`): a field left out is its default, which older apps read the same way. `welcomed` says the app's first minutes were had on this device; until then `firstMinutes` (`hello`, `plans` or `join`) says where they go on, and a value it doesn't know starts them over. They write their defaults back, with `privacy.shareAnonymousUsage`, which tells the next newer app to forget those again. `settings-pages/<computer>/` holds what another computer’s Settings tabs last said (`sections.json` and one file a tab, `version` 1), written only when it changed, at most 256 KB a tab, gone with the computer. An unreadable file or another version is no copy: the page is read again when that computer is there. Never the Vault or accounts. Older apps don’t read the folder. |
| Runtime rendezvous | `run/{engine,bridge,serve,keeper,tools,host}.json`, `*.pid`, `*.version`, sockets | Box server and bridge writers stamp v1 and the primary readers gate it. Others are unmarked, and build and release values are descriptive. Readers verify PID and command before trusting a process. `serve.json` also names when its process started (`startIdentity`, optional): the native keeper keeps a resident it has no record of only by it, and readers that don't know it pass it over. OpenCode’s private service records at `run/agents/opencode*/server.json` are unmarked, with PID, start identity, port, password and (for staged programs) executable. The plain text files beside it in `texts/` are subagents’ instructions that server reads, named by their contents, and go when it ends. So do the unmarked `opencode-held/projects/*.json`, what a held project hands over (`project-starts.md`). `opencode-own-servers/*.json` is unmarked too: the person's own servers for folders whose project has some of their names, written anew before a folder is opened, with those older than an hour gone as the server starts. The compatibility probe uses the same format in `opencode-probe`; older residents ignore that folder. An agent’s install under way has `run/agents/installs/<agent>.json` (v1): the PID and start identity of its maker’s installer, and whether it was already started again (`resumed`). It goes when the install ends. A box that starts and finds one stops that installer and installs the agent again, once. Older boxes ignore it. What was loaded of an agent Kuvo loads itself is kept until it's all there, so the next try goes on from it: `run/agents/programs/bun/.bun-download-<version>.zip` and, for OpenCode, `tmp/.agent-part-<package>-<version>`. One of an older version goes with the next download. |
| Runtime markers and locks | `run/{stopped,paused,attached,serve.needed,keeper-check-now,keeper-check-peer,.rental-turns.lock,.rental-preparing.lock,work-awake.json,keeper-restarts.json,keeper-room,serve.answers,serve.step,serve.moving}`, lock directories, replacement tokens | Folder. Presence, timestamps and ownership, checked by the matching keeper. An owned lock publishes `owner-<pid>-<token>` with its directory. The name stays readable by older releases. The file holds `pid`, `startIdentity` and `boot` when all are available. Otherwise the writer leaves it empty as before. For empty or damaged contents, readers check the process against the file owner and the roles that take the lock. A read error leaves the lock held. |
| Repair and update state | `run/{repair,update,engine-swap}.json`, `run/update-steps.jsonl`, `update-trial`, `updates/rollback/`, `app/versions/v_…/shared` | Folder; the bridge handover plan and the program and engine drain records are format v1 (layout 18). Shell inputs must stay readable by the rollback binaries. In `run/update.json` the optional `seen` object holds the highest signed version read on `stable` and `beta` independently. Each entry advances only on a higher version. Older keepers ignore these fields. The next status write replaces a damaged, unreadable or unsupported record. The installed release on its channel and the matching signed offer still count if this history is missing, including after rollback. A failed status write never blocks an update. `update-steps.jsonl` is an append-only diagnostic log of update transitions, read by line. The Mac app exchange file records the staging directory key and expected directory identity (device, inode, owner). Optional `exchange-failed` beside it identifies a read-only bundle the app itself could not replace. Older versions ignore both files. The updater's word to the app, `updater.json` in the app's versions folder (`updates`, `administrator`, `past`, `process`), is Folder: a missing `past` reads as false, so an app keeps Sparkle on the frozen feed until a box past 0.8.0 says otherwise. |
| Usage data | `run/analytics/{identity,switch,daily,limits,routines,tasks,versions}.json`, `queue.jsonl`, `sent.log`, `running`, `crashed`, `update-seen` | Folder, this computer's alone. Apart from the IDs, the switch and the sent log, kept only while sharing is on and deleted when it's turned off. `running` was the bare version in plain text and is now JSON (`version`, `uptime_s`); an older version still reads its presence as an unclean exit but sends it without `previous_version`. `crashed` was empty and is now JSON (`commit`, `phase`, `uptime_s`); older versions only check that it exists. Newer versions read the plain-text `running` and an empty `crashed`. In `switch.json`, `pendingOff.taken` may carry `at` (the "off"'s number) and `epoch` (which main computer took it); older versions ignore them and go by `revision`. |
| Installed release | signed `boxes.json`, `box-<version>-<target>.tar.gz`, extracted manifest | Signed `kuvo:"box/1"` up to 0.8.0, `kuvo:"box/2"` after it: box/1 plus `requires`, the version a computer runs (it or a later one), confirmed and moved, before it takes the release (`kuvo_keeper::stone`): `"0.8.0"` or a later stop, and always before the release's own version. Readers before 0.8.0 refuse box/2, so they update to 0.8.0 first; 0.8.0 and later read both, and box/1 forever. Both are signed in the same domain (`kuvo-box v1`). A box/2 manifest with no valid `requires`, or not a Rust release, is refused, and so is a box/1 one with `requires`. The pack's own `box.json` stays box/1. The mandatory `pack` in box/2 points to the same archive as `packs["aarch64-apple-darwin"]`. The signed bridge stays byte-for-byte as in 0.8.0. Writers omit `switchAt` in box/2. Absence means immediately to 0.8.0 and later. A signed later time still applies, and a malformed field invalidates the release. The pack is checked by size and hash and is never installed if verification or the engine compatibility check fails. The published feeds that carry these envelopes are in [releases](../releases.md#two-feeds). |
| Rehome journal and staged trees | rehome record, path plan, data copies, backout, counts | The journal decoder requires `v:1`; step names checkpoint the move. The 0.5 to 0.7 import runs as a registered step. The run-wide count map is compared key by key by old readers, so never add a top-level numeric marker to it: it would fail a resumed move. `updates/start-fresh` (`{"formatVersion":1, "neverUp"}`) is flushed before anything is set aside and removed once the fresh home is whole; `neverUp` says a moved Kuvo that hadn't come up is there, which is asked again before it's set aside. `updates/rehome/tried` (empty) stands from a move's first try until one is done. `updates/rehome/never-up` (empty) stands from a finished move until its Kuvo has come up; a later `run/serve.answers` counts as that too. `updates/put-back.json` is a copy of the move's `publication.json` (`version`), kept in a fresh home while something that move changed outside both folders couldn't be put back. Each start tries again; it goes once that's done, with the earlier app's folder, or after 30 days. |
| Marketplace waits | `run/marketplace-waits.json` | `v: 1` and `waits`: what was pasted into Marketplace while GitHub took no more requests from this computer, with when it's looked at again and, once it was, what it found. Another version's file is read as none and replaced by the next wait. It stays on that computer and isn't backed up: losing it means pasting the link again. |
| Skill update check | `run/skill-updates.json` | Unmarked local record: `checked` is the last daily check's unix time and `told` maps each skill name to the version already told in notifications. Older readers ignore `told`; an unreadable file is checked again after the start delay. Only the computer that keeps the skill list (the main computer, or one with no setup) writes it. It stays on that computer and isn't backed up: losing it costs one more check and at most one repeated notice. |
| Logs and disposable caches | `run/{serve,keeper,browser,fleet-update}.log`, diagnostic JSONL, downloaded pricing/model/package data, `run/lists/sessions-v2.sqlite` | Folder. Readers tail text, tolerate a cut final line, or rebuild the cache. Upstream content is external. `run/lists/sessions-v2.sqlite` is the session list as last known (`list`, `sessions`), written by the rows that changed. A damaged one is set aside in `run/lists/sessions-corrupt/` and begun again from the sessions. 0.7.2 and the betas kept `run/lists/sessions.json` and `sessions-v1.sqlite`: read once where there's no v2 yet, never written, removed once the update can't go back (`kuvo_store::replaced`). Marketplace's list is `box/marketplace/catalog-signed-v1.json`, the answer of `api.kuvo.run/v1/marketplace/signed` as it came: `{list, signature, key}`, the list's bytes and an Ed25519 signature over `kuvo-marketplace v1\n` and them. Its signature is checked at each start; one that doesn't hold is as none. `catalog-v1.json`, which versions up to 0.8.0-beta.104 kept without a signature, is deleted unread; one of those started again fetches its own. |
| Legacy Mac source | legacy app preferences, JSON and bot/group/letter files named in `PROTOCOL.md` "For released Macs" | The staged importer knows each historical layout, writes into staging only and never rewrites the source. These retired layouts have no marker. |

### The setup database

The setup owner keeps the keys for this computer, its roster, the main computer and its signed records
in a single SQLite transaction in `run/setup.db` (WAL, synchronous FULL). Each field has a row. Shared
values, receipts and leadership records have a row per kind, operation and term respectively.
The Mac Helper keeps the private keys in the Keychain. When a removed Mac asks to join again,
`phone-link/pending` holds one staged replacement in the same rotation format as `phone-link/key`.
The committed `keyNow` selects it. The Helper promotes the selected keys on an identity request
and deletes the pending entry. Sign-out clears both entries.

After a denial the standalone setup keeps its new identity and `joinWork`, including the original
setup and the `previous` computer key matching `departedKey`. A later request can finish with the
same identity and carry that origin along. Acceptance clears the record. Older versions that
do not recognize a returning computer treat the outstanding join as already in use.

Schema 2 stores each distinct field of `setupChoices` in `choice` and each retained version, conflict
or receipt in `edit`. The current value and earlier versions share unchanged fields. Ordered lists of
local row numbers preserve the field order and the history order. Unused rows go away in the same
transaction.

Schema 3 does the same for the earlier versions, open conflicts and receipts of every other shared
setting (labels, names, personalities, notices and so on), whose current value stays whole. `separated`
lists the settings kept this way, so an edit doesn't write it. Which versions and conflicts are kept
stays the setup owner's decision: an edit made offline has as long to arrive as before. A read-only
check still reads schemas 1 and 2, and the first save brings them to 3. The link file's version and the
signed document format stay the same.

For forwarding, a member saves the exact bytes the main signed in pieces split at values, receipts,
individual choices, history entries and their fields. The order and signature travel with the saved copy. Only changed pieces are added, and unused ones are
deleted in the same transaction. Missing or damaged pieces invalidate that copy. The member checks the
signature and origin before forwarding it. The accepted values and membership stand on their own.

While an update from the file format can still go back, writers first replace the **complete** v1
`run/link.json` under the existing lock. That file counts during the trial. The database records its
digest so a change in an earlier release is taken in on the next attempt. If the mirror or its state record is damaged,
Kuvo can rebuild it only with a complete v1 file and no confirmation receipt. Under the setup
lock it moves the damaged database and its journals to a private `run/setup-damaged-*` folder
before importing again. A read-only inspection leaves the files alone. The first confirmed open
or save makes the database authoritative. A later trial between database versions keeps that format.
The v2 file supplies the fields needed before startup, including the public key that selects a staged
Keychain identity. It omits the shared values, receipts, leadership history and forwarding copy. Kuvo
repairs it from the database on startup and replaces it only when its contents change. Even if 0.7.2
edits that file, its edits cannot grant membership or make a different computer the main one.

The local setup position can keep one optional `handoverErased` entry with the setup, holder, term
and expiry of the lapsed grant. It lets a returning main finish signing after a restart. A new
position replaces it. Earlier versions ignore the entry. It never grants authority.

The database records a digest of the accepted rows, import state and previous revision. After commit,
`run/setup.head` records the new revision. An interrupted publication can leave that receipt one commit
behind. The running owner takes the saved change even if publication fails and finishes publication
before the next change. A missing, damaged or older database cannot start a
fresh setup in place of a confirmed one. If a restore leaves an older database beside a newer receipt,
opening stops and keeps the files. A complete restore of both together is a consistent snapshot.
Backups shared with another computer carry the accepted setup, never the local identity database.

### The Work Queue's database

`kuvo_store::work_queue` has the tables. Each JSON column holds the record as other computers get it, with the fields this version doesn't know.

- `item (place, id, owner, number, status, removed, json)`: an item without what the tables below have of it. The columns are read from it. `place` is `own` (on the main, the whole list), `copy` (this computer's copy of the main's) or a setup's own rows until its main took them.
- `note`, `event` and `mention (place, item, n, json)`: a row for each note, line of history, and text that names other items. `n` is the order: it has gaps, so an entry that comes in between moves no other. A `mention` has its note's `n`, or 0 for the description; `item` has `"mentionIndex":1` for them, or in a list an index that isn't of the item's own texts.
- `part (place, item, field, key, json)`: the description, and each entry of `files`, `links`, `sessions`, `handed`, `relations`, `revisions` and of `choices`, `receipts` and `additions` in `offlineEdits`. `key` is an order as `n`, or the entry's name in a map.
- `version (place, item, n, json)` and `said (place, item, field, n, json)`: the versions in `offlineEdits`, each without its fields. A field has a row from the version (`n`) on in which it changed, empty where it's gone.

  A list is in one place whole: in rows, or where it's empty in `item`. (Read from `item` too where it's there in full.) `kuvo_store::work_queue::rows` takes an item apart as it's saved, writing only the rows that aren't as they were, and puts it together as it's read. Everything else has it whole, and between computers it's as it was.
- `change (kind, id, json)`: what waits, by `kind`: `to-main` (made here while the main is away), `outcome` (what became of an item added under a temporary ID), `forward` and `answer` (requests about the Work Queue sent on to another computer; the others are in files of their own), `edit` (an edit made in the app from an earlier revision, and what became of it). `shown.made` in a `to-main` change is the item it was made on: the main's copy can say so before its answer arrives.
- `receipt (kind, id, digest, answer, at)`: `tool` is an agent's call, `added` an item the app added (by the item's ID), `act` a request about the Work Queue from another computer. A tool call's answer is let go after 30 days; its ID and digest stay, so a later retry is refused rather than made again. An act's receipt goes once the act is too old to be accepted, an added item's after 31 days (its ID still says it was added).
- `made (id, item, answer, at)`: each change of an item another computer asked for, saved with the change itself. `id` is the first 11 characters of the base64url SHA-256 of its operation, and the main sends it on with the change, so whichever computer is the main by then never makes the change again; `answer` is only where it was made. How long it's needed is `kuvo_store::age`'s rule: a row goes after 31 days, and a change asked for more than 30 days ago, or by its date only more than a day from now, is refused, so none is made again once its row has gone. No item carries receipts.
- `step (n, mark, json)`: the last changes of the main's queue, on the main and on each computer with a copy: at most 2,000, of 4 MB in all. `mark` is the queue's check after one, and `json` is what other computers are sent of it (below). A new version in an item's `offlineEdits` says all of what the item says, so its `fields` aren't kept there: `was` has what the version before it said differently, and the change is put together from the item as it is now, the last one first (`copies/steps.rs`). An item that's gone for good has its last texts there only while an earlier change needs them for that. A computer that missed some gets exactly those; one that missed more gets the whole queue in pages.
- `fence (kind, id, json)`: `deleted` and `departed` IDs.
- `state (name, json)`: `labels`, `numbers` (the ledger: leadership epoch, accepted revision, leases, use), `main` (the main's count of its changes, and the `check` of its items at it), `copy` (how far this computer's copy goes, its `check`, and of whose list; a missing `check` is worked out from the items, the same on every computer that has them at that count), `kept` (below), `moved`, `taken`, `opened`, `handed`, `github`, `github-account` and `peer:<key>` (what a computer on an older version told of its own items).

`queue.kept` is beside the database once there was one, and the `kept` state in the
database says it's that one. Without the state, an empty database beside `queue.kept` is a
new one in place of one that went missing. It's never shown as an empty list or handed on:
its state becomes `{"missing": true}`, reads and changes are refused with the reason, and a
main waits for a computer that has the list instead of taking over with none. It asks those
online every 30 seconds until then, about 190 bytes each. The main's
copy, or the list another computer gives a main, ends it. With nobody else to give the list,
`queue.db` has to be put back from a backup, or `queue.kept` deleted to start an empty one.
A database of beta 104 or before has neither and is taken as it is. Those versions ignore both.

The stamps below don't change the database's version, and no item is rewritten for them. An item can have
`revisions`, a map from a changed field name, `n:<note ID>` or `e:<event check>` (a removed
history entry) to `[time, computer, value check, previous value check]`. The time is the
larger of local milliseconds and one above the greatest time already on the item. The
computer is the first eight bytes of its public key, encoded like the checks. A check is
the first eight bytes of the canonical JSON digest. A missing field or deleted note checks as
null. If a new history entry predates one already here by the wall clock, its
`h:<event check>` stores just the logical time and computer until the entry ages out.
Note identity is independent of its displayed number. The number preserves append order
across clock changes. Mention ranges move with their text. Binding an unresolved reference
leaves the text stamp alone. Number notices have an empty slot. An issue linked to a previously
numbered item carries `renumber` only until the replacement is allocated.

The newest stamp per field or note wins. An older writer retains the map and can change
a value without renewing its stamp. A mismatched value check identifies that successor.
Its time comes from the field's own edit event where available, at least one above its
old stamp. The computer is empty when its identity is unknown.
Without a stamp (`copies/reconcile.rs`, `takes_other`):

- A copy that went on from the other one has the later value of every field. It did where
  it holds the other's last change, and all its notes and history.
- Otherwise the field's own change event dates it, or the note or removal date. `related`
  and `unrelated` date a link, in whichever of the two items they are: the link itself is
  kept in the item with the lower ID. `handed` dates the queue. `moved` within one status
  dates only the order. An unrelated edit never dates a field.
- A full history (50) with no event for a field can have lost it. The field then counts as
  changed at an unknown time up to the oldest event. It wins against an earlier date and
  loses to a later one.
- Where neither side has a date, the row that was changed later wins. Where the rows have the
  same date too, the main's wins. Chance never decides.

With two mains editing at once and more than 50 later events, the true order can't be known.
The rule above falls back, and the other value can be read. A value that lost is recorded
as an ordinary note with a deterministic ID, also where the winner is empty, so it survives
a repeated merge. The winner gets a stamp that names it as the successor, so a
later merge with either copy says the same. No reader can recover edits absent from all
surviving copies. The usual limits of 200 notes and 50 events apply.

An `e:` entry goes once the item's 50 events all are later than it: no older copy can bring
that line back.

The state of a soft deletion must outlive the 50 visible events. Beta 104 clears
`removed` on restore. Where neither side has a stamp for it, a live copy with fewer than
50 events and no `restored` was never restored, so the deletion stands whatever else was
edited. With a full history that starts after the deletion, the live state is the successor
of that particular removal. It uses one tick after the removal, independent of the time of
any subsequent title or priority change. This inference for two unstamped versions depends
on their clock order.

Offline edits keep one chain of revision bases. A client with an unknown base must
refresh. Merge outstanding choices by ID, decisions by operation and additions by key.
A settled choice leaves a `c:<choice ID>` entry in `revisions` with `[time, computer]`, and a file
taken off an item an `f:<short check of the file>`, so that no older copy brings it back (the last 200).
If a beta 104 branch has the decision that introduced a choice and the choice itself
is absent, the merge treats that choice as settled.

The optional `derive` index in a saved step maps item offsets to
`[clock or null, observe]`. A computer on beta 104 is sent the ordinary patches.
For a peer with `work-queue.recovery`, a patch in a checked step or a return can be
`["r", patch, clock or null, observe]`. A clock is one `[time, computer]` for the
write. The receiver computes the field stamps from the old and new values. When
`observe` is true it appends the offline snapshot locally, applying the same retention
limits. Only exact reproductions use this encoding. The step check covers the full
result. The first observation uses an empty version chain and retains the other
fields of the new history. Peers save the expanded step, so whichever is the main
later can send it to a computer on beta 104.

A permanent deletion is final, unlike a move or a soft deletion. Its existing `deleted`
fence can include the setup, and then counts only there: another setup's fence neither hides
an item nor is told. Copies keep only the address and deletion time in that setup.
There is one receipt per permanently removed item. At one removal per day this adds 365
receipts in a year. Neither time away nor a change of main proves that a backup cannot
return the item, so the receipt stays for the life of the queue. A member running beta 104
keeps a deletion marker as a temporary operation receipt. On upgrade Kuvo turns surviving
markers into permanent fences. A member that missed one asks for the difference at reconnect.
Each incoming row, including a pending return, is subject to local deletion receipts.
If an incoming row is withheld or normalized, the copy keeps the position and
discards the sender's check and the steps leading to it. A local removal without
a replacement check invalidates the old one in the same transaction. The next
comparison counts the rows actually stored, including after restart. A main without
`work-queue.recovery` can't be told of a deletion, so the copy holds its rows as they are:
withholding one would bring the whole queue again with each comparison. Taking the queue
over still leaves them out. While receipts differ, a main sends the whole queue once for each
of its positions. An announcement
cannot answer a request the member has yet to send.
The member repeats the check until the main confirms agreement with `deleted: true`
in the check, step reply or last page. A whole queue alone cannot settle a difference.
`copyDeletes` carries at most 16,384 entries per list. On sorted key pages `after`
is exclusive and `through` inclusive. A missing bound means the end in that direction.
Absence outside the page has no meaning. A whole queue and a takeover copy assemble
only pages with the same sender, queue check, term, sequence and page count.

While returning edits to a restored main, `change` can hold a `merge-made` row keyed by
setup and item ID. Its value is the list of operation IDs absent from the main's copy.
An empty list means none are missing. Without a comparison, the original receipt set is
available for older returns. Settling the item removes the row in the same transaction.

An item keeps the status somebody gave it. That a session on it is at work or asks is saved nowhere: every computer works out what shows from the session lists (`queue/turns.rs`). `held` on a link is when a status was chosen while that session was at the item. For Todo, Backlog and Waiting the session's own computer has the main take it away when the next turn begins; for In progress it's when the question the person moved on from was asked. `activeTurn`, `firstTurn`, `automaticProgress` and `needsYouAutomatically` are from earlier versions and mean nothing any more.

### The wake-ups' database

`kuvo_store::wakes` has the tables. Everything is by `place`: a bot's ID, or a conversation's.

- `place (id, session, directory, hold, retry_at, retry_wait)`: whose they are. `session` is empty for a bot, whose conversation is in its own folder. `hold` keeps them from going: `paused`, `archived`, `moving:<move>` or `restore-review`.
- `wake (place, letters, name, due, repeat, note, summary, made, sending)`: `name` is what it's delivered by, and a conversation takes a message of that name once. `sending` is the conversation it's on its way to: cut off there, it goes again by the same name.
- `watch (place, letters, every, checks, note, summary, next, reading)`: `reading` is JSON, what its last runs printed and an alert on its way. Optional `consent` is what the person's yes to its check is kept as: a digest of the check, its folder and the rules that asked about it. Optional `waits` (`asks` or `refused`) says why its check may not run now. Older versions ignore both, and both stay on this computer: neither goes along in a move's files. A watch without a `consent` that fits runs only where its conversation may run its check on its own.
- `sent (place, letters, name, delivery, session, made, at)`: the last time each went, kept 30 days, or for as long as it comes back.
- `undo (place, id, what, at)`: what its own agent did that Undo takes back: `what` is JSON, the whole wake-up or watch it canceled (`canceled`) or the note it added to the one that waits for the person (`noted`). The last 70 of each place, for 30 days.
- `state (name, value)`: `files` says how far the older files were taken in, and `unread` (JSON) lists the bots and conversations whose own couldn't be read yet (`bots/` or `wakes/` where that whole folder couldn't), and `left` those whose files count no more and couldn't go to the trash yet. `cancelled` (JSON, ms by ID) says when a Stop put one in `left`: while the update is still on trial, one the older version changed after that is read again; any other never is.

0.7.2 and the bridge it comes through kept them as files, in each bot's folder and in `wakes/<conversation>/`. They're taken in as Kuvo starts (`files` = `tried`), each bot's and each conversation's on their own, with what a sandbox set or cancelled and the bridge was still to take (`inbox`, `.taking`, `.took`). A folder that 0.8.0-beta.104 moves to another computer is read the same way, with what was sent and what was on its way (`.occurrences`, `.delivering`, a watch's `pending-v1.json`). One whose files can't be read keeps them, holds back only its own, says so where those are asked for, and is tried again each minute. What can't be understood of them is logged by its letters and goes to the trash with the rest. While the version that brings the database is on trial the files stay as they are and still count for the version it may go back to: each start takes them in afresh, nothing can be changed, and those that are due wait, three minutes at most. Once it stays, only the database counts (`taken`), and the files go to the trash for 30 days (`away`). A later update waits for nothing: both versions keep them here. Only someone who installs 0.7.2 by hand over a later version would have its old folder fire again.

A conversation's attached file that a wake-up or watch names stays after the conversation is deleted, as one a bot's job names does (`attachment_changes.rs`).

### The Vault's records

`kuvo_store::vault_rows` has the tables, `kuvo_services`' `vault/signed.rs` decides whether they count, and `vault/store_rows.rs` makes the changes.

- `row (kind, part, id, place, json)`: an item (`kind` 1) or a permission (2), in the order of `place`. A change writes the rows it changes.
- `part (kind, part, digest, rows)`: the digest of each of the 256 groups, by the first byte of the ID's SHA-256.
- `head (kind, number, digest, signature)`: what all rows of a kind come to, signed with the Vault's own key together with a number that goes up with each change. On a Mac the Keychain remembers that number too.
- `pending (sealed)`: the change that's under way, sealed with the Vault's key. A part of most changes is outside this file: the password, the pause, the Keychain's number, the activity. What's still to do is kept in the same commit as the rows, each step can be done twice, and whoever looks next finishes it first. A password is written before the row that names it and removed after the row is gone.

Rows that don't come to their signed head, a head with an earlier number, no head where there was one, or no file where `items.json` or the Keychain says there was one: the Vault shows that it was changed from outside, allows nobody anything, and refuses every change, a pause too. (Where only the permissions were changed, the person can still pause.) Nothing is written over what's there, no file is made in its place, and it's never taken for an empty Vault.

Which number was the last is known from the running Kuvo, and on a Mac from the Keychain as well. On Linux and Windows nothing outside the file says it, so after a restart a whole older `vault.db` counts, with the permissions it had, and so does the file without its `-wal`, which is an older state of it. Copy the three files together, with Kuvo stopped. (The items and permissions of a setup's Vault come from its signed list and aren't affected.)

What's taken away goes from the files too: `secure_delete` writes over it, and the log is emptied after an item is removed or a password changed. A change that can't be finished (the Keychain refuses, the disk is full) is tried again by whoever reads the Vault, after two seconds and then less and less often, up to once a minute, and at once with the person's next change.

The versions before kept both lists whole in `items.json` and `grants.json`, with the change under way in `transaction-v1`. While the version that brings the database is on trial, those are all it uses, so the version it may go back to misses nothing. With the first change after it was confirmed they're taken in with the numbers they have, read back and compared, and then `items.json` and `grants.json` are replaced with `{"v":3,"in":"vault.db"}`: until that's there, the files count, and where it can't be done everything goes on in them. There's no way back from then on. An older version refuses that file, and one of its own put back over it counts for nothing. Beta 104 doesn't start once the setup is in its database. Where it does start (with a setup file of its own put back), it finds items it can't read and adds nothing, but on a computer that's by itself it can still write `paused.json` and `activity.jsonl`, whose formats are the same.

### The Vault's list

`kuvo_store::vault_list` has the tables. What's left of a removed login has an additive `time` (when, in milliseconds), which goes along with a late removal; one without it goes by its number alone. A row's JSON is canonical (sorted keys), since computers compare digests of those bytes, and keeps the fields this version doesn't know.

- `row (part, id, json, digest, …)`: an item with who may use it (`grants`) and its pause; what's paused as a whole (`all`) or for a bot (`bot:<id>`); a removed item (`removed`, with the list's number and the day `on`; `made` where an old main removed it earlier than the list took that); `removals`, up to where removals may have been let go of; `branches`, where a new main went on from (a list that was in the setup document: from nothing, with its rows at number 0). `at` and `last` are the list's numbers at which the item itself, and anything in its row, last changed.
- `part (part, digest, rows)`: the digest of each of the 256 groups, by the first byte of the ID's SHA-256. The signed digest is over these.
- `next (id, json)`: a change that waits for its signature.
- `missing (id, json, …)`: what the list here once said and its main doesn't know of.
- `state (name, json)`: `head` (what the list here comes to), `next` (what the waiting change comes to) and `signed` (the latest signature seen); `unseen`, the last one of an earlier main whose rows never came.

A list's number is the relay's term of its main (`relayTerm` in the leadership; two mains that didn't hear of each other can lead as the same `epoch`, never in one term) and a count, and only goes up. The last 1,000 removals are kept, and every one for 90 days. A password is only ever let go of where the list has its removal, or says another computer alone keeps it. Without a row it stays, unused.

### Turns still being saved

An ACP holder's turn can list its native child session IDs in `state.children`.
The list ends with the turn. Earlier holders ignore it. When the list is missing,
the resident can read those IDs from the open turn's subagent tool calls.
The optional holder field `cancelling` keeps discarded prompt IDs until their
answers arrive or the process ends. A single null covers older prompts without
an ID. Earlier residents ignore the field.

`run/agents/opencode/turn-v1-<session>.journal` starts with one turn note, followed by
newline-delimited JSON changes for each new message ID, child call or change of server.
An incomplete final line is ignored. The journal lasts until the turn ends. Older residents
read and write `turns.json` at handover. Its turns are taken into journals on the next start.
If both versions carried the same native turn, the journal also takes any missing message IDs.

A shell that outlives a turn has a separate local `run/agents/opencode/shell-v1-<id>.json`.
It identifies the command, native session and original server process and keeps the
start time and order. The new resident can resume the shell without reopening a
finished turn. The note goes when the result is handled, the session is stopped,
or the original server or session is gone. Older residents ignore it. An incompatible
change needs a new name.

When another writer holds a subagent's database, `agents/sessions/<id>/child-end-v1.json`
keeps just the unsaved transcript rows through the idle row. The idle ID makes replay safe
after a second crash. Once the rows are saved the file goes. A damaged file is moved to
`child-end-v1.damaged`, replacing any previous copy. Older readers ignore these files.
An incompatible change needs a new name.

### What Undo notes of a conversation

`agents/sessions/<id>/messages-v1.sqlite` holds a conversation's messages and, from `user_version` 2,
what Undo, Edit and a handover need beside them (`session_store/undo_rows.rs`). A change writes only
its own rows, and taking the conversation back to a message removes them in the transaction that
removes the messages.

- `undo_note (about, message, at, unfinished, note)`: what's noted around the turn of a message, about
  the project's `files` or a bot's `memory`. `note` is JSON (`before`, `at`, `files`, `others`, `after`,
  `until`, `failed`, `unsure`). `at` is there while there is something of the note to forget, `unfinished` while its turn goes
  on. A note of the files that's more than 8 days old keeps only its time, which is all Undo still says
  of it; one of a memory goes after 7 days.
- `undo_memory_since (only, at)`: since when a turn without a note of the memory changed nothing of it.
- `before_prompt (agent, message, place)`: how far each agent had been told the conversation before a
  prompt, as JSON (`seen`, `seenSteers`).
- `undo_unread (name, kept)`: what an earlier `agent.json` had in their place that isn't of that form,
  as it came. Nothing reads it.

As a conversation moves to another folder on this computer, `movingTo` in its `agent.json` names that
folder until its notes are gone. It's written before the header with the new place. Cut off in between,
the notes stay where the header still has the old place, and count for nothing where it has the new one.
During this window `revertNow`, `revertAt` and `revertFiles` stay in their usual place. Betas 105
and 106 can redo the staged change with those fields and the cut's file snapshot. The optional
`movingRedo` object holds `revertTo` only for the source. Without that map at the top level an
older reader cannot mistake the move for an interrupted Undo and restore files in the destination.
Once the header moves, the new reader discards all four fields.

Version 1 is the messages alone. A Kuvo that knows only that refuses to write to a database at 2, as it
would leave the notes behind, and still reads its messages. A newer version is refused the same way.

Beta only, and gone after 0.8.0's first update: 0.8.0's betas kept all of this in `agent.json`
(`snapshots`, `memoryNotes`, `threads.*.beforePrompts`). It's taken in as a conversation next changes,
or by a slow look over the rest once the update is confirmed: the rows and the version in one
transaction, then `agent.json` without them. Cut off in between, it's taken in again. While an update
is on trial nothing is taken in, and a conversation still at version 1 is changed in `agent.json`.
A conversation that moves to another computer brings `beforePrompts` there in its `agent.json`, which
every version reads. Its notes of the files and the memory stay behind, as the files they name do.

Reading a conversation opens its database for writing, though it changes nothing (`query_only`): the
last to close it folds SQLite's log into it and removes the log, which one that only reads can't. The
database keeps the time of its last message.

The optional `firstMessageTitleHash` in an agent's `session.json` matches the title only while it is provisional. `firstMessageTitleFile: true` lets the first words replace a file name. `titleRequest` is `sent` before a disposable title call or `retry` after a transient first failure. A final title clears the marks. Older readers ignore the two new fields and still recognize the hash. A changed name with a stale hash is final.

### A conversation's transcript during a turn

When a waiting message divides an answer, each continuation carries
`metadata.kuvo.splitFrom` with the source step ID (`step`), zero-based content
part (`part`) and UTF-8 byte offset within it (`byte`). The original row starts
at (0, 0) and keeps the step's usage. Each piece runs up to the next start
or the end of the step. All boundaries, pieces and intervening messages
for one answer commit together. Replay applies those cuts before merging progress, including when
the agent groups the text differently across deltas. Older readers ignore
the extra field.

One assistant step owns one usage report. Replaying its ID reuses that report.
When a process is retried, the retry notice carries `metadata.kuvo.attemptUsage`
only for charges the adapter reported outside a step. Both a replay and a
retry started as a new prompt read the bills of the same logical turn.
The idle row commits the resulting conversation totals in
`metadata.kuvo.usageThrough`. The header takes that absolute value, including
on repair after a crash. An inherited idle row in a fork keeps the original
conversation's `time.usageSession` and cannot set the fork's totals. Older
readers ignore these optional fields. An old idle row without a checkpoint
can still repair its outcome, but cannot establish a missing usage total.
Without a surviving holder or idle, repair builds the same checkpoint from
the finished steps and retry notices since the preceding idle. It skips
inherited rows and counts each source step once.

For a cumulative price, the charge and the reading that produced it commit
together in `attemptUsage` or `usageThrough`. Their optional `costReadings`
entries hold the latest total and a fingerprint of the native conversation
per agent slot used in the turn. The header takes those entries with the
cost. A plan advances the reading without a charge. Claude Code uses the
older `claudeCost` in its agent state only until the first checkpoint.
Older readers ignore `costReadings` and keep using their own counter.

Messages, handoffs, finished steps, tools, completion and idle commit with SQLite synchronous
FULL. Pictures are in place before their references. A timer saving only live text in an
unfinished step can commit with NORMAL. A process crash leaves that text readable. A power
cut can lose text since the last FULL commit. The next FULL commit flushes those WAL frames
in order, and SQLite also syncs the WAL before a checkpoint. A mixed save, replay or retry
uses FULL. Older residents read the same database and WAL.

During conversion the old array remains authoritative. SQLite builds a private, disposable
copy with syncing off and no WAL contents. Only after a successful conversion and close does
the store publish the new file with its normal file and directory barriers.

The session list can reconstruct its display rows. Their WAL commits use NORMAL. A change to
a retained stop, including clearing it, and the rollover to a new baseline both use FULL.
Live SSH registrations and model lists are caches. An unreadable registration authorizes
nobody. A missing model list can be read again from the agent. A holder's empty journal and
lifecycle log need no initial flush. A dead holder's journal is evidence only. Its JSON
record still needs a durable save because older residents require a complete record for
retention and it can carry handoff state.

Between commits the turn can keep its connection for three seconds. Each process keeps at most
eight idle writers, each with the database, WAL, shared memory and the usual reader lease.
No transaction stays open. The next write takes the conversation lock and checks the files
again. The same open database, WAL and shared memory under the lease keep their directory
barrier across a sibling's rename. A changed file takes the normal open and recovery path.
The idle row can use the open connection for its last FULL commit and checkpoint on close.
A failed write releases the writer. Finishing,
branching, exporting, editing or retiring closes it too. Retirement waits for other processes'
leases before it removes the directory. The last write and the WAL size limit still allow the
usual checkpoint on close.

Reading a model's context window for display does not publish a session header. Up to 64
recent hints can wait for a turn's outcome. An agent's own measurement wins, and a different
conversation or model cannot inherit the hint.

### Approving a move

The source publishes one journal (v2 for projects, v1 otherwise) in `run/moves/mov_<id>.json` before waking the destination.
The attempt id stays the same through retries of that operation. A fresh press after a failure
gets a fresh id. Optional `reservation` holds the explicit settings choice and file names,
the destination and continuation for a tool move, waiting message ids in dispatch order per
session, and any self-move answer until it is in the transcript. An empty list in `waiting`
reserves an idle conversation’s line for input that can still arrive during the copy.
An idle subagent’s line belongs to its parent. `sessions` names the family,
`trip.sessions` the project roots and `turns` the active input ids. The journal references the
immutable companion selection and the current file generation. It contains no private file contents.

A source reservation holds new work even during `wake`, `check` and the first copy. The initial
project entry has no phase until its settings are frozen. Recovery can reuse a matching frozen
choice. An idle row written during repair carries the optional `metadata.kuvo.interruptedTurn`
of the open turn. Only its matching recorded input or an explicit cut can supply the stable
continuation ahead of the queue. On failure the source releases that queue. Otherwise the
destination activates it under the same decision as the staged files. Existing journals
without a reservation retain their earlier admission and continuation rules.

### Bot originals

An outgoing bot's v1 move journal and its cleanup row in `run/moves/left.json` can carry
`botProof`, the local SHA-256 of the bot's ordered tar entries before compression. It travels
with neither the manifest nor any notice. The sender compares the folder with that proof
before switching and again before removing its original on return or expiry. A changed or
unverifiable original stays in the trash. For these backups the saved transcript sits beside
the original in the same trash entry, under `<bot>.conversation`, so the bot can have its own
`conversation` folder. An older reader ignores the optional proof.
The receiver checks extracted bytes against the bundle, then seals the installed folder
with a local `botProof` after rebinding the workspace and agent. It checks that seal before
accepting ownership. A new source generation replaces a held copy before the decision.
On a visiting project or bot the destination saves the `verify` step with the pending
activation. It repeats verification after a restart until it records the decision to
claim the copy. A returning project retains its own durable landing decision.

### Sessions taken with a bot

The source stages `run/moves/<move>/companions.json` once, as a v1 additive object with
the bot conversation id, selected items, reasons to stay and approved settings names and
identities. It contains no settings contents. The parent move journal’s optional `selection`
identifies the list, `cursor` and `child` name the current ordinary move, and `taken` and
`stayed` are its partial result. The optional `movingSession` line is saved and cleared
with `child`. A computer watching the move can keep it as optional `progress` in the
existing `elsewhere.json` notice. A changed or unknown selection stops the batch. The source
removes the file with the move’s staging directory. Only the short `companions` result
goes in the bot bundle and destination journal.

### A session waiting for a command

A received Activity copy can keep an optional `commands` array alongside `rows`.
It holds only the sessions waiting on commands in that copy. The next copy replaces
both. Version 0.8.0 reads the ordinary rows and ignores the array. A command
notification in the inbox or transcript can carry `metadata.kuvo.serviceResult`
when a service ended. Its owner still receives the notification. Older readers
ignore the mark. No notification or transcript is rewritten to add it.

A running command in `run/work/background/` can include its observed TCP
`ports`. A Kuvo command in `run/background-commands/` can keep `service: true`
so an interruption or a retried notification keeps that decision. Both fields
are optional. Older versions read the ordinary command fields as before.

### The messages' database

The session's `agent.json` can keep `missedPrompts`, the IDs of messages still owed in full. The optional `promptReceipts` entries group native attempts by turn. Each names the agent, the native thread and message ID when known, the carried message IDs and a phase (`prepared`, `handed` or `proven`). They survive replacement of a native Undo checkpoint. Undo drops entries with their turns and restores only the carried messages that remain. The optional `thread` and `ifAbsent` fields in `starts` identify the native conversation and what to do if the agent has no receipt. If the original start already left the queue, each outstanding request sent with a continuation waits under its own ID. Its `starts.carrier` names the original turn. Only a receipt for that continuation's native message can settle the group. Retry is the default. A stopped request can go with the next prompt (`carry`), and an uncertain write waits for the person (`wait`). Older versions ignore the additions, so a conversation that moves to another computer takes `starts` along only where a retry is allowed. A steer's optional `steerReceipt.missed` says its agent never read it, saved before its transcript row.

`kuvo_store::messages` has the tables and the one thread that uses them.

- `message (session, id, state, place, input, at, sent)`: a message from when it's accepted until its conversation goes. `place` is its place in the line, none once it left. `input` (its words and files) goes once it was sent; the ID stays.
  Its `state` says where it is: in the box's queue (`kept`), in its agent's line (`waiting`, `starting`, `unread`), or gone from both (`sent`, `gone`). It's in one place: the change that puts it in the line takes it out of the queue.
  A file sent inside a message (`data:`) waits in the conversation's attachments folder, not in `input`: `files` has `{uri: file://…, mime, name, inline: true}`, and its bytes are read again when the agent gets the message, or it's edited, taken out or moved. A message whose file couldn't be put there has it inside, as from a beta, and so has one sent while an update is on trial: the version that may come back reads nothing else. The clean-up of attachments keeps what `input` points to.
- `line (session, queue, line)`: what holds for the whole of a conversation's queue, like a pause, and of its agent's line.
- `state (name, json)`: what holds for the whole database: `mail-said` and a `mail-heard:<computer's key>` for each other computer (the numbers of the mail between them, `messages/numbers.rs`; the newest 1,000 stay), `files-read`, the trial the lines in files were last taken in for, `damaged`, when this database took a damaged one's place, `forgotten`, until when rows of `done` were forgotten, and `queue-files-trial`, the trial the queue's files were taken in for, while they're there.
- `done (kind, id, digest, progress, answer, at, ends)`: what was already done. A row is begun (no `at`) before anything is done and answered after it; one that can't be begun isn't done. How long it's needed is one rule for all that's done once (`kuvo_store::age`):
  - What was asked for more than 30 days ago, or by its date only more than a day from now, and isn't known here isn't done, and who asked is told why. When that was, its ID says (a version 7 UUID, `msg_…`, `wqa_…`), or the call's `made`.
  - So a row goes 31 days after it was begun (`ends`), or answered where that's later: once a day, and first an hour after Kuvo started, never while an update is on trial.
  - Rows that go leave behind until when they were begun, and a day more (`forgotten`). With a clock that's right that's always more than 30 days ago. Where it ran ahead, it keeps what it forgot too early from being done again once it's right.
  - An ID that doesn't say when it was made, like an earlier Kuvo's tool calls or one another program chose, is taken as new where it isn't known. Its row stays (`ends` is 2^53 - 1), or it could be done twice. A tool's or a change's answer goes from it after 31 days. So it is for each `tool`, `owner` and `vault` row brought along from a beta's files; the others get their 31 days.
  - What isn't known here and was asked for before `damaged` or `forgotten` isn't done either, and who asked is told: it may have been done and lost. Only a call to stop something goes through. One of these times that's still to come is from a wrong clock, and becomes now. What the clock of a calling computer is ahead by (its letter's `at`) is taken off its call's `made`.
  - An ID that doesn't say when it was made is refused after a repair for as long as it may still be asked again: an hour for a tool's call, which its agent sends again for some 80 seconds, and 31 days for the others.
  - A message is never refused for either, as it may have waited for a computer that was away. Its conversation tells whether it has it.

  By `kind`:
  - `tool`: an agent's tool call, by its key.
  - `call`: what another computer asked to have done here, by the call's ID. The digest is who asked (`<computer's key> <conversation>`). `progress` is how far a start got. The answer goes once that computer has it, or after 30 days (a list's after 2).
  - `call-answer`: this computer's own calls that got their answer.
  - `told`: the message a late answer was told in, by the call's ID.
  - `draft` and `send`: a message offered, and one given to its conversation, by the conversation and its ID. `progress` is what was asked, until it's answered.
  - `vault`: a Vault tool's call, by its conversation and operation. The digest is of what was asked, the answer has every value masked.
  - `owner`: a change of one of this computer's records, like a conversation's queue, named by its operation.

Where the database is damaged, all that can still be read of it goes on in a new one, made in `run/messages-mended/`. The damaged one stays beside it in `run/messages-damaged-<when>/`, the latest one only.

[Release admission](updates-unstoppable.md#when-the-new-release-can-take-work) keeps the resident from accepting changes until the keeper commits. The following compatibility rule describes the earlier writers and the files a new reader can still find.

While an update is on trial, what a Kuvo before this database reads (`inbox` in `agent.json`) is written after each change, before it's answered. What isn't written there yet is marked `behind`, and tried again. That Kuvo's own changes are taken in once, as the next update is tried (`run/previous` tells one trial from another): Kuvo started again within the same trial goes by the database, and so does one that was up before the next was tried. Where that Kuvo went on from a file that was behind, what left the line here stays out, and what only this line has waits as not confirmed, unless the conversation has it.

Account rows in the existing local and peer lists may include `metadata.signInEndsAt`
(Unix milliseconds). A blocked notice in `run/notices/told.json` and its peer copy may
carry `data.signInWait`, the local provider ID. Both are optional. A 0.8.0 reader uses
the same account and notice without those details and applies its usual ten-minute
news lifetime. The queue keeps the existing per-conversation receipt.

## Starting a resident

The ownership fence in `run/resident-epoch` reaches disk before discovery. A malformed `run/link.pid` or `run/serve.json` names no resident. An I/O error still reaches the caller. Both records are flushed because a rollback can run a beta.103 or beta.104 reader before a new resident replaces them. Those readers require valid JSON even after a power cut. Discovery must still identify a live resident and pass its authenticated check. Atomic replacement suffices for the build identifier, SSH readiness marker and current stall display. The phone activity marker survives a reboot because older clients use its date.

One owner keeps the wake database open across import, admission and scheduling. Each migration decision still commits separately. The additive usage tables and indexes are one schema transaction. The tools and Marketplace records keep their keys across starts and are written durably when their address or keys change.

The queue migration receipt outlives both the old index and its waiting prompts. A retry seals the removals even if the names have gone. Only when both the receipts and the old files are absent can startup skip those barriers.

## Message formats

The route schema in `box/crates/kuvo_protocol` is the route index; `box/test/fixtures/routes/` holds endpoint examples. The relay protocol's type byte, the encrypted link type byte and each mail discriminator are separate from schema versions.

| Family | Rule |
| --- | --- |
| WebSocket relay | Fixed binary opcodes and lengths, unmarked. Unknown opcodes from the relay are skipped. A new frame version needs relay negotiation and neighbouring client readers before anyone writes it. |
| Link framing and handshake | Noise IK with a v1 prologue; the host closes on a future hello. |
| Encrypted session messages | req/res/data/cancel/ping/pong and stream frames inherit the negotiated session v1. |
| Peer mail and legacy Mac mail | Authenticated JSON in Noise K mail v1. All `mailFor` messages are stamped, and unsupported mail is refused before dispatch. The subkinds below inherit it. To a peer that names `line.mail-bytes`, long base64 texts go as bytes behind the JSON, and to one that names `line.mail-packed` all of it goes deflated where that's less (PROTOCOL.md, "Format versions"); any other gets the JSON alone. Ordinary mail carries `n` so peers can [reject repeats](message-delivery.md#mail-between-computers). Beta 104 and earlier ignore it and send none. |
| Peer list refresh | Peer mail v1. With `line.setup-list-deltas`, reconnect checks the last revision. Only a reader with `line.setup-list-chain`, the revision heartbeat and the inventory check can be sent `chain: true` on a small edit. It replies only on a gap. Full copies and repairs still get receipts. A missing base returns `setupListsAck: 0`. With `line.setup-lists-revision`, the activity heartbeat confirms an unchanged list with `setupListsAt`. Only an exact match renews the in-memory receipt time. A mismatch uses the same missing-base reply. Earlier readers still get periodic list copies or deltas. With `line.setup-list-rows`, a delta names only the bots and projects that changed (`botRows`, `botsGone`, `projectRows`, `projectsGone`). With `line.setup-list-fields`, a session that was there names only its fields that changed (`sessionFields`). The journal always has them whole (`bots`, `projects`, `sessions`), as earlier versions read them. Each peer’s `lists-deltas-v1.jsonl` is checkpointed into `lists-v1.json` before the journal reaches 1 MiB. A row a later Kuvo tells in a way this one can’t read is left out, and the others stay; `short` in either file then names the version that read it, and a later one here asks once for the whole list. Readers without it ignore `short`. With `line.agents-revision`, `agentsAt` confirms an unchanged directory. A different or missing revision asks for `agentsFull`. With `line.agents-delta`, `agentsDelta` changes the exact revision named in its `base`, which is kept in memory only. With `line.setup-lists-check`, a restarted publisher sends digests (`setupListsCheck`) before any copy, and `setupListsHas` answers what differs from the kept one. With `line.archive-revision`, `archiveAt` confirms the last whole archive copy. A recipient missing that revision asks for `archive`. Older computers get whole directories and archives. An optional `libraryDigest` on a `library-copy` request identifies the last complete copy without its clocks. An updated sender acknowledges readiness with `libraryReady` and its own saved digest. An older sender ignores the digest and replies as before. |
| Peer copy deltas | Peer mail v1. With `search.sandbox-copy` on both computers, authenticated memory mail carries zstd-compressed search batches, text deltas and revision receipts. A receipt can name refused IDs in `refused`. Their revisions count toward the digest and keep the copy incomplete. The optional directory map `searchCopies` gives the time each rental’s index first became complete here. Earlier releases ignore it and exchange no search copies. With `line.copy-deltas`, `archiveCopy` and `noticeCopy` may carry `delta` with `at`. Library negotiates the same for `libraryCopy` via `libraryDeltas: true` on its request or ready reply. A restarted publisher may send `copyDigest` with `archiveAt` or `noticeAt` to check an existing file against its new revision. The base and result are base64url SHA-256 digests of compact JSON without the copy clocks. Each piece is a literal string or a half-open byte range in the base. A mismatch requests a whole copy. What’s compared is exactly what was said: where the receiver can’t read all of a copy, it keeps the original in `archives-v1.json` or `notices-v1.json` too, so what a later Kuvo adds never costs another whole copy. A change or a later revision of either is a line in `archives-changes-v1.jsonl` or `notices-changes-v1.jsonl` beside it (`at`, `seen`, and `delta` as it came or `same`, the digest of the copy that still holds), until 256 lines or 256 KB are written into the whole file. An earlier Kuvo reads and writes the whole file alone: it has an earlier revision at most and asks for what it missed. A line that doesn't start from what the file has is passed over. Bell decisions merge by ID, so `noticeMarks` with `marksBase` carries only changed decisions since that exact revision. An optional `missing` list on `ask: "copies"` limits the reply to those fields. Earlier readers keep their whole-copy and revision exchanges. |
| Peer activity heartbeat | Peer mail v1. With `line.move-deltas` and activity revisions, `movingAt` confirms the exact list of moves between other computers. Only then can `moving.delta` replace a full `moving.moves`. A mismatch asks for that snapshot alone. Earlier observers keep the active minute snapshot. With `line.activity-revisions`, `activity.same`, `archiveAt`, `noticeAt` and `noticeMarksAt` name the last complete publications from that sender. An exact match renews the saved receipt time for activity and notices and the in-memory receipt time for archives. Bell revisions are remembered only after a complete merge and forgotten on restart. A missing revision requests `ask: "copies"` or the existing `ask: "archive"`. Older peers keep receiving whole activity and notices and their previous archive format. |
| Peer models | `run/peers/<key>/models-v1.json` and peer mail v1. With `models.told`, `modelsAre` names the sender's models by a fingerprint of their content, and `models` carries `{fingerprint, catalog}` when the receiver asks (`missing: ["models"]`) or they changed. The file holds the last one taken. Optional `received` is the local time the catalog changed, absent on older copies and outgoing mail. It orders names independently of setup list confirmations. An older reader ignores it. The field `short` names the version here that couldn’t read all of it: a later one asks once more. Older computers neither send nor read them, and get an empty `catalog` in the lists. |
| Setup changes | Peer mail v1. A change to one of the setup's values goes as `act` and is answered with `acted`. With `setup.changes-once`, the main computer takes each once and in its computer's order by `at`, and answers an older one with the `last` number it took. The usage switch's `seen` names the change its computer had. Members send nothing of usage data until the main computer's `usageAt` (`[epoch, sequence]`, on `agents` and `agentsAt`) or `usage` (the sequence, on `lease-changed`) matches the copy they have. Older computers neither send nor read these fields. |
| Bot deletion checks | Before a round of scheduled work, `askBotDeletes` and `botDeletes` use peer mail v1. A fresh request ID ties each answer to its round. Only a held edit can authorize deletion. Older computers ignore the question and send held edits as usual. |
| Signed document payloads | Peers, phones, personalities: signed v1 plus revision `n`. Unknown schemas are rejected and signed bytes are forwarded unchanged. |
| Document exchange | digest/give/ask/part and phone resync inherit peer mail v1. Readers compare digests, verify parts and authenticate the finished document. With `line.activity-revisions`, `docs.same` on activity carries base64url SHA-256 of the compact JSON `docs.have` array in order. An exact match repeats the comparison against current local documents. The receiver keeps inventories in memory and requests `docs.ask: true` for a fresh `have` on a mismatch or after restart. A reconnecting main asks members for their inventories. With `line.copy-deltas`, `docs.replicaDelta` can carry a copy delta over the original signed setup JSON and the new signature `s`. The receiver verifies the reconstructed document as usual and reports its current inventory if it cannot reconstruct it. Earlier peers still exchange full inventories and signed documents. |
| Work Queue peer exchange | Peer mail v1, in `workQueue`; unknown subkinds do nothing. With `work-queue.steps` the main sends a change as it's saved, to computers that are online: `steps`, each with `items` (`[id, patch, made…]`: a patch of the item's fields, `null` where it's gone, and the IDs in `made` of what other computers asked for in it), `check`, and `at` (term and count) only after a takeover. A patch names the fields that changed (`kuvo_peers::copies::patch`): a list only what was added, taken out or changed in it, a text only the part that's new. Its places only go up, so it never makes more than there was and it says; one that doesn't, or `items` that name an item twice, isn't taken. `check` is made of the one before it and of the changed items as they are now, so a copy that comes to another has missed something: it sends `ask` with its own, and gets those `steps` with `from`, the `check` alone, or the whole queue in pages (`queue`, whose `from` is the `check` it was asked with). After a restore, `copyMerge` returns what the main lacks. With `work-queue.recovery`, a changed row is `[id, base check, patch, made]`. A missing item and returns to beta 104 use the original row shape. A changed base leaves the return pending until rebased. A return uses one ordered offer until its last page goes, then checks the main's copy before sending anything still missing. A permanent removal carries a reserved `!milliseconds.item-check` receipt in the checked step, retained by beta 104. On `ask` or `copyState` the optional `deleted` check compares receipts ordered by time and ID. `copyDeletes` compares a shorter prefix, or short keys for divergent sets, and returns missing `[ID, milliseconds]` pairs. Beta 104 ignores the additional mail and continues to use its local fences. A copy asks once on each connection, and the activity heartbeat says `check` from then on. `hold` asks for `held`; A write for the main is an `act` without `at` and `method` (the mail's own `at`, and always POST); `acted` answers it and brings its change along, so of an item it says only `named`: its `id`, and as `more` what the answer has beyond it. A new main asks `copyState`, hears `copyHas`, and takes what it lacks with `copyGive` and `copyGiven`; `copyMerge` and `copyMerged` bring it what a computer changed under an earlier main. |
| Group chats peer mail | Both computers must advertise `group_chats.v2`. An older one is said to need its update, and its mail is never translated. A part goes with what the person asked for (`asked`), and whoever has it can say no after it began (`reason`), only where the computer advertises `group_chats.wishes`. The start of a new session on another computer (kind `start`) carries what the bot that brings it may do (`lead`), added as it first leaves and the same from then on. A released computer reads the rest and starts it in Ask First. The end of a turn (kind `settle`) says why an answer written in it couldn’t be posted, and what it said (`unposted`). A released computer reads the rest: that the member left no reply. It says too whether something cut that turn off that wasn’t the person’s Stop (`cut`), so that it’s given again. A released computer takes it for one that was stopped. The files of a message (`files` with a client command or a page) and what became of them (kind `files`) go only to a computer that advertises `group_chats.files`. One that doesn’t reads where each file is, in the message’s words. When a chat was made (`createdAt`, in a list’s rows) goes only to a computer that advertises `group_chats.created`. What each part of a result comes from (`from` in a finish, and `own` or `item` with `asked`) goes only to a computer that advertises `group_chats.from`: without it, that work waits for the person’s yes on the card. That a part which had begun is called off (kind `callOff`), and the question whether one cut off for long is still that computer’s (kind `stillMine`), go only to a computer that advertises `group_chats.call_off`: a part isn’t given on from one that doesn’t. Only the chat’s own computer calls a part off, and only the one it was handed to asks. A new name, a deletion (client commands) and what a member is to forget (kind `forget`) go only to a computer that advertises `group_chats.manage`. Work for one that doesn’t starts only after the person’s yes on the card. Authenticated peer mail v1 carries `{kuvo:1,delivery,body}`. The sender keeps one delivery ID through retry and the destination binds it to that sender and payload. Directory, read/detail, client command, invitation/start, grant, action, receipt, delivery, cancel, settlement and result use separate kinds. Reject unknown versions and kinds before any effect. A group chat never uses a group seat. |
| Agent seat mail | turn/state/result/steer/stop/drop/work/held/report/memory via `seat` inherit peer mail v1. Receivers dispatch by seat kind. |
| Messages held for a rented computer | `custodyHeld` inherits peer mail v1: something was left with the relay for it, so it asks. A rented computer asks every five seconds, as before, while any other computer doesn't name `line.custody-told`, and otherwise as it connects, as it's told and once a minute. |
| Followed conversations | `sessionFollow` (`open`, `part`, `keep`, `stop`) and, with `line.peer-conversation.together`, `sessionFollows` (`keep`, `serves`) inherit peer mail v1. An older computer never gets the second and is kept as before. |
| Usage and Insights peer mail | Limits, plan reset, usage history and settings, Insights pull/page/summary inherit peer mail v1. Only a pull with the optional `summary` query permits a summary reply. Its optional `known` digest suppresses unchanged groups. Only `delta: true` beside it permits a checked copy delta over the exact JSON of those groups. An older sender ignores the query and returns its usual page. Screen groups stay in memory and never advance the record cursor. Limits may carry `read` and `knew` on a count of resets, `resetsUsed` (account row, then the computer that noticed, to its last sign of a used reset) and `countWithin` (account row to milliseconds): older peers ignore them, and a count without `read` is taken as an hour older than its reading for Claude, so it's offered for less long until that computer is updated. A plan reset's answer may carry the same `sign`. The optional usage heartbeat field `check` requests the other digest and Insights cursor. The optional `fallbackRevision` covers fallback price flags omitted from the legacy digest. A peer advertising `line.usage-fallback-revision` checks both values on startup and uses the existing `ask` for a missing or changed copy. Older peers ignore these fields and receive the complete history on first contact. Insights resume at the receiver’s saved cursor after a reconnect, with one outstanding page per peer. Between two that advertise `line.usage-on-demand` nothing of usage history and Insights goes unasked: a pull is sent while someone looks or for the daily copy. Its optional `usage` (the copy of the accounts’ hours that’s here) is answered with what’s newer. With any other peer both send as before. |
| Fleet release mail | want/metadata/none/part inherit peer mail v1. The embedded release manifest is verified (`box/1` or `box/2`, and signature) before any part is taken. |
| Device push notice | The APNs wrapper is unmarked and owned by APNs; the notify payload shares mail prologue v1. Keep both readable by installed phone notification code. |
| Pairing and connection hints | Legacy and current URL/JSON layouts coexist with explicit field checks. No version field; changes must keep neighbouring clients working. |
| Box-owned client route requests and replies | One version header on routed bodies for HTTP, session transport and SSH. The box validates versions and answers v1; Rust clients write v1 and refuse unsupported replies. Capability names and legacy aliases gate features. |
| Agents bridge HTTP API | The bridge stamps authenticated replies and refuses explicit unknown request versions; legacy requests are accepted. |
| Upstream engine and tools APIs | External. Kuvo versions only the outer routed exchange. |
| Mac host service | Authenticated hello and known routes; the retired host keeps its predecessor shapes, which stay readable. |
| Browser keeper and streaming sockets | Socket upgrades bypass the ordinary route marker; browser data endpoints go through it. CDP is external. Control messages and media framing are identified by build and opcode. |
| Vault broker / local agent sockets | Local socket protocols with their own checks; SSH agent traffic is external. |
| SSH and keeper command channels | `box route` replies are versioned and stdin takes an optional version header. Setup, pair, seed, repair and tool commands use fixed command-specific shapes with older fallbacks. |

## Upgrade rules

- The folder layout version lives in `folder-version.json`; the layout is frozen at the value in `box/crates/kuvo_store/src/layout.rs`. A missing marker means layout 0. Steps run in order; each starts with a journal checkpoint in that file and commits its version atomically. A restart replays an unfinished step and skips committed ones. Rehome publishes the checkpoint with its staged data and rolls the staged move back if it is cut before placement commits.
- A layout checkpoint never authorizes rewriting a family whose content version is unsupported. Family readers and writers keep their own checks (signed bytes, per-record JSON, SQLite schema).
- A SQLite database of Kuvo's own is read with `sqlite::open_saved`, or opened to write, before its version is looked at; never with `open_index`, which is for others' files. A database's first save is made with SQLite's rollback journal, before WAL is on. Where Kuvo is stopped in it, that journal is still there, and SQLite refuses a read-only connection until one that may write has taken the save back. `open_saved` does that first. It writes nothing where only reading is allowed, or once another Kuvo has the home, and says so at once. A newer version's file is put right the same way, as its own Kuvo would, and then refused with all it had saved.
- Layout steps are additive so builds from before the marker can still use the folder in a rollback. An incompatible disk format uses a separate path older binaries never read, rewrite or clean up, and its upgrade must test: the old reader at the old path, the new reader at both paths, and an interrupted upgrade and downgrade with the new bytes intact. Use an additive v1 at an existing path only when the previous reader gives those bytes the same meaning.
- Folder versions govern disk layout only and never cover message formats; external bytes keep their native encodings.
- A route can answer HTTP 409 with `unsupportedFormatVersion` when a local record blocks the operation; screens should show the format, which computer or file refused, and retry or update. Mail refusals only reach the receiving box's log.

## Rules for readers and receipts

The first effectful reader of a socket, command, signed envelope or archive checks its own version before any effect. An explicit future version is refused and its bytes are held untouched, never rewritten or cleaned up. Unmarked input means the deployed contract.

- **Commands and files.** `box route`, setup JSON, settings and credential seeds, internal installer invitations and cancellation receipts, release envelopes (`box/1` and `box/2`, before staging), repair and update records, the helper job journal and `host.json` check their version before any key write, folder adoption or process action. Deployed token prefixes (`guarded-` plus 48 hex, `kuvo-add-1.`, `kuvo-cancel-1.`) stay byte-for-byte compatible. Recovery that meets an unknown or truncated record holds and logs.
- **Resident launch.** The keeper and Kuvo Helper launch `serve --resident` from the selected release ([resident launch](one-client-process.md)). The `bin` link switch is atomic and keeps the previous target; rolling back to a split release restores its discovery and demand records.
- **Routes and sockets.** Box routing and the bridge check the route-version header, and the box rechecks a new bridge at a handover. The browser keeper checks its control record before accepting a key and on every dispatch; the media header carries a version; CDP and JPEG keep native formats. The vault holder checks the keyed hello and each request and answer.
- **Leadership checkpoints.** Keep original envelopes for verification and forwarding. In checkpoint manifests, archive pages, replicas and the saved link, preserve unfamiliar shared entries by kind and outcomes by operation ID, including extra fields and explicit nulls. Writers keep the [common fields](../../protocol/PROTOCOL.md#your-setup). Readers validate known records and retain unfamiliar JSON even when fields are missing. An unfamiliar outcome status reserves the ID without authorizing a commit. Carry the same JSON values into the next main's signed documents. Earlier beta readers can reject a page with an unfamiliar kind.
- **Replay fences.** A forwarded or retried act leaves durable records so a retry cannot run twice: an origin fence on the forwarding box (machine-local, pinned to the original destination) and a claim or outcome on the accepting service, keyed by setup and device operation. Ownership and authorization always come from the receiving adapter. An unanswered claim stays ambiguous; a new primary that can only prove an earlier-epoch claim refuses the repeat.
- **Typed drafts.** Outcome lookup belongs to the draft's original accepting box; owner resolution follows only the setup's accepted replacement chain, never a session move. A move carries the replay fence, not the outcome, so the old draft route cannot run the same draft at the destination. Bytes without a provable address gain no inferred issuer.
- **Move evidence.** A bundle with replay evidence is manifest v3, and a single handoff with evidence uses the `evidenceHand` message, so old readers refuse or withhold it. Fences are durable before the held move is acknowledged and may outlive a canceled move. A conflicting independent decision blocks arrival.
- **Submission discovery.** Receipt paging uses a machine-local, rebuildable SQLite index of addresses (no payloads or decisions), outside backups. Canonical records are reopened to verify authority, digest and outcome. While evidence is still indexing, a move holds and discovery returns a partial page; a missing responder or issuer change keeps the answer incomplete and the reader retries the same position. Discovery never dispatches the original operation.
- **Relay reservations.** The reader adopts an unmarked reservation only when it matches the source and point, and keeps future journals and partial bytes.

## Group chats

Each computer keeps its group chats, and its mail about any, in one
[database](../../box/crates/kuvo_work/src/group_chats/store.rs), `group_chats/group_chats-1.sqlite`. The
[group chat types](../../box/crates/kuvo_work/src/group_chats/types.rs) define what’s in it, as JSON.

- `chats` has one row for each chat: its `id`, its `revision` and the rest of its record in `body`, without the
  lists that get longer as it goes on.
- `rows` has those: each row of `messages`, `results`, `checks`, `outbox`, `partings` and `receipts`, with its
  `place` in its list. A save writes the rows that changed and the chat’s own, in one transaction, only if
  `revision` is still the one it started from. So it costs the same however long the chat is.
- `mail` has what this computer sent and received, by `peer`, `direction` (`in` or `out`) and `delivery` ID, with
  the `digest` it came or left with, `acknowledged`, `unsent` and the `body`.
- A message that can’t be read shows as “This message can’t be read.” in its place, and its row stays. Any other
  row of a chat that’s missing or can’t be read keeps that chat from opening, and the others open. What’s for it
  and from it waits until it opens. Mail that can’t be read is left out: its digest is still known, so it’s neither
  taken twice nor sent again.
- An optional field can be added to a body: an older Kuvo reads the rest and drops it when it saves that body.
  Anything an older one would misread needs a new `user_version`.
- A conversation’s attached file that a chat or mail names stays after the conversation is deleted. A new
  `user_version`, or another place for such text, goes into `DATABASES` in
  [attachment_changes.rs](../../box/crates/kuvo_store/src/attachment_changes.rs) too: no file goes while one of those can’t be read.
- What an agent read isn’t kept, neither in `receipts` nor in `mail`: an agent that asks again reads again.

The host alone writes a chat, before it dispatches anything. A group chat ID starts with
`group_chat_` and stays paired with the creating computer’s key even when the leader
moves. No group file or layout step changes.

The group chats of 0.7.2 and the betas after it (`groups/<id>/{group,messages}.json`) are only read, and stay
until the person deletes the chat. At the start,
before any group chat opens, each [becomes one of today’s](../../box/crates/kuvo_work/src/group_chats/old_groups.rs)
once. `grp_x` is `group_chat_grpx` from then on, also where a pin names it.

- `group_chats/earlier/<old id>.json` keeps `files` (size and time of both old files), `name`, the IDs
  of the `messages` that came along, `meeting`, and `pin_left` where the pins couldn’t be changed yet. It’s written
  last. The chat’s own optional `brought` has the IDs that no note may have yet, so a start cut off in between
  adds nothing twice.
- A chat that’s marked `deleted`, or gone while its note is there, stays deleted.
- Messages written after going back to an earlier Kuvo are added at the end at the next start,
  known by their own IDs.
- Deleting the chat removes its old folder, its note, what each bot here kept of it (`bots/<id>/groups/<old id>.md`)
  and the conversations 0.7.2 made here for its bots. What couldn’t be removed is tried again at the next start.
  Until then, what an earlier Kuvo adds to the old folder brings the whole chat back.
- Its meeting is put in a bot’s schedule once the update can no longer be gone back from. One that came due
  meanwhile is held then, and what can’t be planned yet is tried again each minute. Another one planned after going
  back takes its place.
- What bots did step by step is not carried. It stays in the old files.

- The host supplies `groupChat:{host,id}`, `creator`, leader bot ID, `name`, optional
  `item:{id,number}`, optional `purpose`, `createdAt`, `updatedAt`, `revision` and
  `state`. Times are Unix milliseconds. The first accepted user message and
  purpose commit together. A bot opening supplies both name and purpose.
- `named` says that the person named the chat, so a leader’s plan doesn’t. `deleted` marks one that was
  deleted: what’s left are its IDs, `brought`, and what still has to reach other computers. Its members are in
  `partings`, each until its computer no longer tells it of the chat. It’s in no list, and is kept so that late mail finds it
  gone. A pending parting for a session started for the chat can carry `title` with its original
  `member` name and the last `chat` name. For a start still awaiting its receipt, `startingTitles`
  holds the pair by operation until the member joins or fails. The names go with the existing
  `forget` mail. Both the parting and its mail drop them when done. Older computers ignore or omit them.
  A new session keeps its creating chat in `groupChatOrigin` so deleting another chat it joined
  leaves it hidden. Its computer clears that field, sets `groupChatGone` and, only if the original
  title still matches, sets its new title in one header change.
  What was in its rows is overwritten, also in the log, there at the latest when Kuvo next starts.
- The mail of a deleted chat loses its body once it’s done with, on its host and on the computers of
  its members and those the person wrote from. It keeps its ID and digest, so one that comes again is known. A member’s computer keeps the results and
  parts it was given, as handed out work goes on. Files shared in the chat expire as other attachments do.
- Ordered `members` keep requested specs, attribution, admission receipts,
  availability, when a pending invitation was sent (`invitedAt`) and per-member read cursors. The host reserves
  session IDs before provisioning. The destination confirms each admission.
- The actor saves `agenda` with each point’s stage, stable needs, bindings,
  settlements, findings, objections, decision and the result that `recorded` it. `missed` keeps
  who was asked and didn’t answer, which leaves the question open for someone else, and with `again`
  for them too.
  Resolution freezes objections. Each can receive one answer and one rebuttal by its original author.
- A chat has no end. `state` is `resting` when nothing is due, and `rest` says why. `leaderDue`,
  `asked` (the person’s messages, with who is still to answer), `reserved` (questions given to
  someone, who may still be joining) and `scopes` (messages that allow a new plan) are what a
  next turn can come from. With none of them no turn is given, also after a restart.
  `alone` counts the leader’s turns in a row in which nobody answered, without those whose question
  is still open. After five the chat rests. `again` says that the leader’s turn is another go at the one
  before, which was `cut` off or ended `undecided`: after the second of those the chat rests. `rest` says
  `stopped` where that turn didn’t end by itself. An older Kuvo that saves the record drops both. `unposted` keeps answers that were written and couldn’t be
  posted (`member`, `text`, `why`) until the leader’s next turn has them. An older Kuvo that saves the record drops them.
- `messages` holds public rows in host sequence order, with references for
  attachments. `viewedThrough` tracks the user.
  `files` are what came with a message: name, size, SHA-256 (`id`) and the `computer` that keeps it,
  under `attachments/<id>/<name>`, where it stays. The file itself is never
  in this record or in peer mail. A member’s computer brings its own copy to
  `attachments/<session>/<start of id>/<name>`, in parts over the project link. `missing` says which
  members couldn’t open it when they last tried, and why. An older Kuvo that saves the record drops `files`.
  `grant` fences one live prompt by group chat, revision, grant ID, member, computer,
  conversation and prompt. It says `since` when and up to which message (`through`), and has no
  deadline: a turn ends when it answers, when that exact turn ends, or when the person says so. `requests` tracks hands raised. `checks`
  keeps pending and settled evidence bindings with their deadlines.
- The host commits a result, its message, its `tasks` with stable IDs, `outbox` and `receipts`
  in one transaction. `results` keeps every one in order, each immutable, with the time and the
  leader that wrote it. A task, a card and a Work Queue note name their own result.
  What the person answered to a result’s questions, and whether its work was handed out, is
  kept beside that result. `allowed` is what gave the go-ahead for each assignment in results from before
  0.8, and is only read: `wishes` in the result say it now. The go-ahead covers each task only as the
  immutable result has it, however late it starts, until the person takes it back. Asks aren’t stored: they’re what is still unanswered. `limited` keeps
  a turn that stopped at a usage limit, with its reset.
  `wishes` keeps what the person asked the chat for, only from Kuvo’s own records: what they typed to
  the bot in the turn that opened it, the Work Queue item they gave that bot, its job when a wake-up
  began the turn, and what they typed in the chat. Never what an agent passes in, nor what was quoted
  or pasted. With one of them behind it, `go` starts the work in the leader’s own words on any
  computer, and the result keeps those it started with. Without one, the person says yes on the card.
  The leader can also say for each part what it comes from: what the person asked for, the member’s
  own job (the leader’s, for a session) or an open Work Queue item. Kuvo looks that up, and keeps it in
  the result’s `wishes` only: an item so named has no `bot`. `refused` marks what the person said no to.
  Stopping the chat forgets them. `used` marks one whose work has ended, or that the person said no to:
  it’s still passed on, but new work needs one without it. `unheard` is the newest message the leader
  isn’t through with. Work that hasn’t started waits for that.
  A task keeps its ID while the leader gives it to someone else. `given` lists who had it before and
  why it left them, and each of them had it under an ID of its own on the wire. `stuck` says what
  keeps it from starting, since when, and whether the leader heard. A result’s `closed` says that all
  its work has ended and whether the person was told.
  Each operation receipt binds origin, ID, request digest and response.
  A changed request under the same key conflicts. Delivery progress and task
  reports may change later.

Mail is saved before it’s sent or acted on. Retries may only advance the acknowledgement and, before
it, say whether a start left (`unsent`). A turn that arrived where it was given (kind `grant`) loses the messages it
came with. The ordinary home wipe covers the entire directory.

A start that left this computer is its recipient’s to settle: the host never declines that task
itself, nor gives it to anyone else. `unsent` in its journal says it never left, and the host clears
that before it sends it. Until then the task can be taken back. A journal without it may have left.
A part whose computer is away waits. After 30 minutes the leader hears of it, also when only the conversation
doesn’t take it though its computer is there (`unable`), and after a week nobody
waits for it any more. The same holds for one that had begun: it stays `started`, with why (`stuck`, from
when its computer was away) until that's back. The leader can take it back meanwhile. Its computer hears so (`callOff`)
and stops it. Cut off for as long, or with the part's message still in its conversation's line, it asks before
the part goes on or begins (`stillMine`), once per time it was away, and waits for the answer. Asked about one
that the host has as `pending`, the host takes it for begun: the word of that is still on its way.
A stop goes before what the same computer still has to send, and names it in `before`. The host
never applies one of those once it has the stop.

A `q_` delivery ID opts a grant, task check, start or report into two receipts.
The destination seals the incoming request before sending an ephemeral
`queued` receipt. This stops retries of the request. The destination resumes
any such request without a saved `reply_<id>` after restart. The final reply
(`delivered`, `ack` or `refused`) has its own outgoing journal and retries
until the sender confirms it with `reply_reply_<id>`. Only this final reply
settles the request. Earlier senders keep their original IDs and single
reply. Earlier receivers can still answer directly.

## The settings' database

`box/settings.db` has one table, `setting`: an area, a name and its JSON. The areas are `settings`,
`new-sessions`, `approval`, `work`, `pins`, `agent-updates`, `browser`, `updates`, `setup-choices`,
`choices-before` and [`project-starts`](project-starts.md#the-answers)
(`kuvo_store::settings_store`). A change is one transaction from any program, and several can be one
(`together`); the running Kuvo tells its readers after each, also after another program's (`kuvo-box
settings`). Reading never makes the file. One that can't be read, or has a newer
`user_version`, is left as it is: nothing is taken for chosen or allowed, and a change is refused.

In `project-starts`, the row `answers` is a text: the id of these answers. `box/project-starts.json`
(`{"kuvo":1,"answers":id}`) has the same, so that a computer whose settings are gone knows there were answers
([more](project-starts.md#the-answers)). A file that can't be read counts as one with another id. Older readers pass over the row, as it has no `folder`.
A row without an `answer` notes what started unasked in Full Access. An answer's
optional `source` names the folder where the person answered if it differs from the project root. Readers fall back to `folder`. Older readers ignore the extra field.
Each field is read by itself: a row whose `answer` can't be read counts as a no, whatever else is in it.
The key is still the project folder and entry digest on that computer.

In `approval`, `since` is when this computer first kept approvals. A conversation without an approval
made here before that goes on as it ran, and nothing is written into it: it's told by its `created`, and
by the moves (`run/moves/moved.json`, `arrived`), as one that came from another computer starts as a new
one (`session_rules::Here`).

Settings then offers to start over (`setup_choices::start_over`), but not while an update can still be
taken back. A new database is made whole as `box/settings-next.db`, with what this computer's copy of the
setup has: what counts on every computer, and what's this one's own there. What can't be read is moved
aside as `box/settings-unreadable-<ms>.db`, and the new one takes its place. Whoever opens the settings
while `settings-next.db` is there goes on with that, so a stop on the way leaves the old file or a complete
new start. Whatever has the settings open shares `box/.settings.lock`; it's held alone while their file is
moved. No older file is read again. `setup-choices` has both sides agreed from the first moment, so nothing
is told as taken back, and `started_over` tells a look at the old settings, still under way, to end there.

`settings` (`kuvo_store::settings`) has a row for each top-level setting: permissions, MCP servers,
models, Git and more, with those Kuvo doesn't know as they are. Its row `kuvo:own` says they're this
computer's own, or, where it's false, that it started with none. Until there is one, they're read from
OpenCode's files, where 0.7 kept them; the first start takes them from there, and later changes to
those don't count.

`updates` says whether this computer gets betas. Its updater reads only `box/kuvo-updates.json`, which the
running Kuvo writes from there at its start and once each change is saved, again until it can
(`kuvo_updates::follow`). Nothing else writes it, so it never says what wasn't saved after all.

The bridge that 0.7.2 and beta.1 come through keeps four of them in files
(`box/{approval,work,agents-update-themselves}.json`, `browser/settings.json`). The first start brings those in with one transaction; one
that can't be read is read from its file until it can be. The area `brought` names each that was, and from
then on its file never counts again. The files stay as they were.

## Notes and offline edits

- Offline proposals carry plain text: session text notes (`run/work/notes/<session>.ordinary.json`), Work Queue notes (`note:<id>`; a legacy note gets a stable ID on the first revision-aware read) and item descriptions (`body`).
- The serving box queues the proposal under its setup and operation ID. The owner reloads state and checks membership, ownership and device authority before writing. A completed operation replays its saved receipt, written with the accepted text under one lock. A legacy receipt keeps its original reply key across rollback or a queue-only move.
- Merge stores accepted hunks against the proposal's base, with operation IDs on insertions: distinct IDs keep two equal insertions, history without provenance is kept once, a competing rewrite keeps both wordings, and an alternative over the text limit stays in draft recovery. Large comparisons split on tokens unique to each side, share a 1,000,000-cell budget and cap at 1,000 hunks; past a budget the span stays one replacement and the user may get an explicit choice. Refining stored hunks never changes an issued receipt.
- At most 32 base snapshots are kept inside the 256 KiB history budget. Deleting a note compacts it to a tombstone with its receipts. If a deleted coding-agent session cannot be confirmed by its backend, the edit is held for the owner.
- A move bundle with notes needs manifest v2 or later. The receiver holds it until the ownership switch, rollback removes only that bundle's note files, and the source retires its copy after the destination acknowledges.

## Managed files in backups and moves

Daily backups and paired restores are retired. Keep the checks for removals already in progress and the [safety copy before switching runtimes](membership-lifecycle.md#removal-and-recovery).

### Publishing a moved conversation

A project travels in one v4 move manifest. Its trip id identifies the transfer,
its roots name the selected sessions, and its lane lists the entire family.
The receiver verifies each root against the same completed transfer before
admitting the family together. Chats and bots still use the earlier versions.
Older readers refuse v4.

The local v1 trip record under `run/trips/mov_*.json` identifies the peer,
sessions and local folder. Its directory holds immutable first and final
snapshots, pack receipts and staged data. The move can resume from these
records after a restart. Older versions ignore the directory. A new version
stops when the record is newer. A move cancellation is an empty marker.
A transfer has at most six numbered passes. Its first-N.json snapshots
and pass-N.json receipts stay until the admission decision. Optional revisions-N.json
records the local identity, size and times of files in that snapshot. On return, the
last pass holds the local comparison and the revisions of the private incoming files.
A missing revision
forces a fresh read. Both sides use the same cleanup as for first-N.json. The source journal's
`projectPass` and the v4 manifest's optional `trip.pass` bind a finished pass number to its
pack digest. A save before switching extends the last pass with a numbered delta. Each
side preserves the previous base before advancing. An older receiver may refuse that
extra pass, leaving the session and its edits on the source. sending.json
records the next pass. pending.json pins the identity of the first private
checkout across a rename. Partial packs in parts/ are kept by digest for
one day. Each recipient has a separate grant beside the shared pack.
An admitted marker protects a working copy from late cancellation. On an
explicit give-up, only the aborted marker remains for one day.

choice.json names the approved files and the source folder identity. The
private settings/ directory holds at most 20 plain files of at most 1 MB
each through admission or cancellation. Their bytes travel only as private
trip-settings/ members of the conversation carry. An optional tripSettings
on a local project remembers the folder identity and approved names only.
Older readers ignore it. A legacy copyEnv yes alone grants no trip access.

The same record can have an origin, with a random return token, the computer,
the project name and the original trip. Only the local departure supplies the
real folder and its file identity. For a third computer, original.json is the
base reconstructed from the differences carried by that pack. A newer
or unreadable record cannot
authorize a landing. The latest- marker for the folder holds the ID for Undo,
session- points a switched conversation to its trip, quiet acknowledges the
landing on the next message and retired is the time in seconds when the last session left a copy.

The original base stays complete while a copy or a copy made from it is
in use. Both ends link the last accepted return as `accepted-<visitor>.json`
for that visiting folder. A later exclusion keeps that version. The visitor marker identifies the folder. This is the next comparison
point even after Undo. The immutable first base still decodes the transfer.
A closed marker acknowledges that a direct child and its descendants have
retired. A fresh placement between two capable computers uses the same
record from the outset. Its listed.json pins the source project ID.
Older placements remain independent and never authorize landing.
An onward pack can carry the inverse delta for the original comparison
or use from_head to reconstruct trees from the commit.

Only a peer advertising `projects.tripCommits` in its current announcement
gets the extra offer fields and requests. The final project offer can name
the visiting copy in `visit`. Home saves that ID in v1 `commits-left` for the
landing card. A later return to the same project replaces Undo but leaves
the first session's recovery address visible. An onward trip passes the
locations of unshared commits at earlier stops in `earlierVisits`. A later
visitor cannot confirm their contents. The notice and receipt are each
limited to 1 KiB. After the switch the visitor
offers `tripCommits` over the project link, with the departure and return IDs,
origin proof, visit ID, commit IDs and kinds, and an optional thin Git pack
by digest and size. Only the original computer can confirm this return. It
imports into private storage, publishes missing tips with create-only
`refs/heads/kuvo/visit/<kind>-<12 hex digits>` transactions, checks reachability
and objects in the actual repository and clears the notice. A reply lost
at this point can be answered from Git without a second import. The list of
IDs and kinds fits in 24 KiB. If it doesn't fit, a ref name is taken, or a
history can't travel, the visitor keeps the copy and the card names it.
On a multi-computer trip the original comparison bounds the history sent
home, even if the last checkout went back to an older commit.

Before accepting the return, home moves any staged files it couldn't put
in the index from `landing/staged` to `box/kept-files/<return>/staged`.
Those files belong to the person and survive Undo expiry. Older journals
get the same treatment before expiry or a new receipt. A distinct staged
version also needs a receipt, even with zero tips and no pack. An old
home's acceptance alone cannot authorize throwing the version away.

If Try Again accepts files after the switch, `late` in the notice allows
home to send `tripAccepted` with just the return ID, including on reconnect.
The visitor still checks the peer, admission and pinned comparison before
advancing. The sending record for a delayed return lasts up to a week.

The visitor saves the confirmed digest of visit, return and sorted tips
in v1 `commits.json` beside the accepted snapshot. Retirement and the check
after the trash week each read the live refs, detached HEAD and all stash
entries again. Only history in the departure, on remote tracking refs or
covered by the matching receipt is safe. Missing or unknown receipts confer
no authority. A newer visitor can recover a copy kept by 0.8.0 from its
accepted return and the open departure once both computers support receipts.

One worker per visit runs outside the move driver. A new move or connection
while it is busy queues one more pass. A refused offer or failed pack saves
the attempted digest, delay and next eligible time in v1 `commits-retry`
(at most 1 KiB). On each refusal of the same return and tips, the pause
doubles from one minute to at most a day. No timer runs. A different
return or changed tips can go immediately. Confirmation removes the retry
record. A crash or lost reply imposes no new delay.

Home prepares a landing in `run/trips/<trip>/landing/`. A v2 `state.json`
selects `land.json`, `undo.json` or `put-back.json`. Each plan records the
folder identity, before and after Git trees, branch tips and report. The
private object store holds home before checkout. Plain folders use a private
Git directory here too. The journal also records the first acceptance time,
a pending instruction and the result. Restart and Retry resume unfinished
work. A separate recovery records the new folder and its identity before
moving the sessions. No other result file can authorize a write. Git applies the
paths still at their old values and the report names any other edits.
Before Done the same plan records the observed result and a reverse tree
that changes only what this checkout installed. Their atomic publication
ends replay even if the state still says Writing. Earlier completed plans
without a reverse tree use the original before tree for Undo.
For conflicts, `before/` and `away/` keep the other versions for the agent.
Where home keeps its own index, `staged/` holds distinct staged contents.
The undo window closes after seven days or at the next landing here.
Older computers ignore this directory. An unknown state version stops
recovery without touching the project.

A session's project pack is a placement archive with `formatVersion: 2`.
Older placement readers accept only v1. Git projects carry one branch tip
(possibly detached or unborn), Git objects and the index and working-tree
changes against the previous trees or the commit. The receiver rebuilds both
trees and checks their IDs before checkout. Plain folders carry only new
contents and changed or deleted entries. For an excluded path both trees retain
its arrival entry. Only an observed removal is a deletion. Names on the
receipt are for display. Git history and tracked settings
travel with the branch. Untracked private settings and edits hidden from Git
stay outside the pack. An optional setup carries a clean origin, the branch
upstream and fallback author settings. Ordinary placement packs stay v1.

The source journal's optional `progressAt` dates its latest saved part count.
It bounds a restart's wait. A repeated offer can get `ready.received`, the
number of contiguous parts kept from zero. Older senders ignore it, and a
receiver that omits it gets the whole bundle. The hash and generation still
have to match before either side can switch.

The source journal binds the transcript digest to the generation and hash before offering a bundle. A change to its conversation family is saved before settling the new family. The destination saves the family and attachment names before installing anything. With no attachments this can be the save that claims the wake folder. Native placement has its own undo journal, so the digest of a placed chat is saved with its arrival before acknowledging it.

The portable transcript is an array. A verified empty array needs no transcript file, just as for a new conversation. For other arrays, `session_store/carry.rs` builds the database in a private directory under the claimed destination. Only this disposable database skips intermediate flushes. The source, received bundle, placement journal and waiting messages keep their usual guarantees. The writer closes the database with no rows left in a side file, then a new reader compares every row in order, including retained pictures. Reusing an existing picture requires matching bytes and sealing its name. Otherwise the original stays inline.

A trial keeps the array for rollback. If conversion or verification fails, the writer reads the array again and checks the digest of the intended rows before publishing the array alone. Failure to verify the array stops placement. If a process dies between making a directory and logging its claim, the next placement can remove the empty directory under the placement lock. A single file in it blocks that removal.

`files::publish_new_with_header` flushes the finished files together, installs each under a new name and seals the directory and its ancestry. It keeps each file handle open from creation through the flush so delayed write errors reach the caller. **Only then** may it publish and seal `session.json`, which makes the conversation visible. A crash can keep the header rename even before the last directory flush. Combining the two directory flushes could leave a listed conversation without its messages. Until placement is accepted the journal can retire exactly the claimed directories, including any abandoned private drafts. Arrival and ownership still require the usual receipts.

On Linux, each file and directory gets an `fsync`. macOS hands those writes to the filesystem with `fsync` and waits with `F_FULLFSYNC` once per writable volume at each batch boundary. On Windows the store flushes file handles with `FlushFileBuffers` and requests `MOVEFILE_WRITE_THROUGH` when installing each name. [Microsoft documents a flush for copy-and-delete moves](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw). Kuvo renames on one volume. There is no separate directory flush here or equivalent documented guarantee for the order in which those names survive a power loss.

Before removing the first original, the source records both the completed backup and its intended path in the trash in one save. A restart keeps that path, or assigns one to a backup saved by an older release. The finishing journal stays until the outcome is saved. A failed cleanup leaves the journal for the next attempt.

### Other managed files

- The session attachment store owns the regular files under the box and Mac attachment roots; expiry and deletion stay with it. A Work Queue item's file list defines its promised files and sizes.
- A Work Queue attachment is known by its digest (`queue/attachments.rs`): only bytes that match the item's entry are read as it, whatever they're called on that disk. Its bytes are on the computer that was the main as it was attached, and follow the main (`queue/bringing.rs`): ten seconds into its term a new one brings those of open items, asking each connected computer once in that term (state `files`: whom it asked), and any other as someone opens it. A member has none of its own: it gets them from the main as someone opens them, then from each other computer that's connected. A computer isn't removed before what only it has is on the main (`unlinkAfterHandover` with the removal's `operation` until then, also from the main itself, which hands over first); what can't come is said, and only a second request takes it out. A file taken off an item (`f:` in its `revisions`) goes from each computer as that change reaches it. Where two copies of an item each have files of their own, it keeps all of them, the second of a name as `name 2` (an entry without a digest then has its name on disk in `named`). The receipt of an item deleted for good takes its files off every computer that has them, looked at as the number of receipts changes and once at each start.
- Attachments are opaque bytes whatever their name.
- A move inventories both attachment roots for the root session and carried children, plus managed references in exports and waiting prompts. Each file has its own identity, size and SHA-256, and a missing managed reference blocks the move. Installation assigns an absolute path under the destination session's attachment folder and rewrites known paths in engine exports, bridge transcripts, session metadata and the waiting queue: in generated notes only absolute-path lines of the final attachment block change; bare prose paths and provider-private native files keep their text. Moved payloads are exempt from the 14-day upload cleanup.
- A payload-bearing or prepared-removal move needs a peer that acknowledges byte verification and format-aware relocation. The destination re-checks bytes at activation and on replay after a lost reply, and an interrupted import clears only its own files.
- Wipe readiness binds the current names and bytes, and is re-checked by a fresh check just before erasure; a missing or changed file withholds the erase, and an incomplete export stops in review without a wipe grant. The readiness hash has its own domain. An updated primary withdraws unversioned grants rather than resending them; the withdrawn generation still accepts a late authenticated completion, while cancel and revise stay closed because the grant may have reached the source.

## Letters posted without a relay

An ordinary pending letter in `run/outbox/sending/<id>.json` can ask for a
start, including one saved by a previous version. This uses the existing ID
and save time. The sender ignores earlier `wakeOnConnect` and `.woken` markers.
Read requests, replies and notices wait for normal presence.

After 24 hours an ordinary letter with `sentTo` waits only for confirmation
from that computer. The sender keeps the existing record for up to 48 hours
from publication, then retires it with the usual completion mark. A peer
that understands `letterReceipt` answers by ID from its existing receipts.
An older peer ignores the question. An unconfirmed letter never asks for
a start or resends its body.

## Read marks on standby

`run/peers/<key>/copies.db` keeps `read-turns-v1` in the existing row format.
Each session has one end time and an applied flag. The limit is 50,000 sessions
per computer. A newer end replaces the previous one. A receipt covers only the
end it answered. Applied rows go when the owner's list catches up, and all rows
go with computer removal. Older releases leave this named copy alone.

Peers advertising `sandbox.read-marks` accept a memory request for
`POST sessions/read` containing at most 128 session IDs and their unread end
times. Only a matching live unread turn is marked. A failed receipt retries
independently while the guest is connected. No read state goes in the check
for pending bot edits before scheduled work.

## Insights origins

Each quarter-hour total in `insight_rollup` already names its computer. `insight_folded` keeps the
first eight bytes of SHA-256 of each counted key and each turn key it superseded, the time and the
superseded flag. Betas 105 and 106 left no link between those keys and the totals.

New totals have a local `group_id`. Each row of `insight_part` links that group to a counted
hash `h`, the optional superseded hash `hidden`, and the amount added to each sum plus the
partial flag. A null cost counts as unpriced. Two copies can share only some calls, so joining
them requires the amounts for the shared hashes. Match copies by hash. Group numbers have meaning
only within this file and can be reused after expiry. The parts go with their total, including
when an older version deletes it. No call body is kept here.

An older total has a null group and its keys have unknown origin. Never infer a link from the
time. Betas 105 and 106 can still read and add to the totals by named columns and write the
unchanged three columns of `insight_folded` by position. If they add to a numbered group during
rollback, any excess of `n` over its part count also has unknown origin.

When a computer corrects its own log by removing a native call, `insight_deleted` keeps its
32-byte key, original time `at` and correction time `deleted` in Unix milliseconds. The mark
blocks stale copies here until a local observation replaces it or the call ages out at 366 days
from `at`. The tables and triggers stay in the version 1 file. Neither parts nor marks travel
in peer mail.

- `sandbox.work` peers can finish a guest copy with a temporary `closing` token on Insights
  mail. The offer (`action: closing`), pulls, pages and final `closed` receipt share that
  token. Use the existing page format and cursor transaction. Neither token nor receipt
  is kept on disk. Earlier versions receive only ordinary Insights mail.
- Each Insights event keeps its original key, computer and observed account, so a retired computer's history survives. The link publishes historical origin keys and labels from accepted computer history; removal saves the display name (older retirements fall back to a rename, a removal record, or the key prefix). Coverage and plan-limit readings, the peer envelope and every page sender still need current membership.
- A change in the historical origin set restarts each peer stream at zero. The optional SQLite state key `export-epoch` keeps the previous release’s stream epoch for the same index, setup, local identity and historical origins. Adding another reader starts only its own copy at zero. Older senders ignore the key and can replay history after a roster change. A `pull` says `packed` if its sender reads packed pages (compressed records); a release before them never says so and gets plain ones, and nothing packed is stored. An accepted origin wins a duplicate-key conflict, historical copies prefer complete observations, and an observed account, once set, stays pinned.
- An Insights detail asks the box for the conversation's current destination (accepted ownership, moves, current roster); a backup match alone does not prove a conversation was restored.

## Kuvo Account service

### Rental enrollment during account handover

The setup-scoped `run/account/*.places.json` uses the account folder version.
Beta 105–107 and 0.8.0 ignore it. Their buyer keeps its own `*.enrolled.json`
when its session moves. On upgrade, even without a session, the buyer renames
that file to `*.import.json`, includes any new checkout IDs in one atomic write
and removes the import. A crash repeats the import by ID. A purchase during a
rollback leaves another legacy file for the next upgrade. Old hold IDs alone
never open places. The original count and 30-day deadline still apply.
Going back to 0.8.0 with an open purchase in `*.places.json` can leave the
sandbox showing “Getting ready…” until the buyer updates again. The earlier
app leaves the record intact. The next update can deliver it even if the
sign-in has since moved.

An open checkout keeps the public key and optional main `epoch` of each offer.
Missing or changed epochs allow refreshing only that key. Expiry alone never
returns a place. The setup main must close the invitation and check both the
current roster and retired keys in the same operation. A confirmed cancellation
uses `until: 0`. The installer keeps its existing `cancelled` mark through expiry
so delayed requests cannot revive the invitation. Joined places stay spent.

A personal computer advertises `rental.places` in the peer directory. Without
it, only the existing sign-in can move. With it, v1 encrypted `accountTransfer`
can carry `rentals` together with or separately from the session. Optional
`checkoutAge` is elapsed seconds. The payload contains open checkouts, current
names and invited public keys, and unfinished erasures. Above 48 KiB it is
the same JSON compressed with zstd and encoded as unpadded base64url. Decoding
is limited to 256 KiB.

On disk `forward` means there is work to pass on. Before sending, the buyer
moves its open checkouts into one `sending` record with a destination `to`
and immutable payload `work`. Its local `turn` increases once per delivery.
A restart, sign-out or change of main leaves that delivery intact. The
receiver saves the purchase and its decision together before acknowledging
the session. It retains the latest `{turn, accepted}` in `received` per sender
in the setup. Repeats echo `accountTransferred.rentals` without applying
the purchase again. A session receipt alone never releases places. A
duplicate arriving after sign-out acknowledges only the purchase. The
sender must validate any remaining session before transferring it alone.

If main changes again, the sign-in can go straight to its new owner. The
buyer sends `rentalResolve {setup, turn}` to the previous destination for the
purchase alone. That peer replies with `rentalSettled` for the same setup and
turn, adding `accepted`. It saves a refusal before answering if it never took
the delivery. An acceptance makes that peer responsible for onward delivery.
An absent or downgraded destination still owns its decision until it updates
or the signed roster records its removal. A refusal or that removal permits
redirection. There is no new resting timer.

The checkout's `places` array keeps stable positions. Reusing an unused
position leaves the others where they were. Each place has an opaque tag,
the unpadded base64url SHA-256 of `kuvo rental place v1`, a zero byte, the
UTF-8 hold ID and its zero-based array index as an eight-byte big-endian
integer. The setup's scoped `POST rentalOffer` carries the invitation hash,
guest key and tag in `invite`, `key` and `place`. The local invitation saves
`approved.rental {key, place}`. An earlier reader of this approval grants
no access. Only an authenticated 404 from the same main in the same term
permits one retry with its earlier `POST code` format. That request carries
the same invitation hash, the same key as `approved`, empty `credentials`
and the optional `place`. The holder checks the signed history first.
An older main checks the approved key but cannot record the place tag.
A main that updates before the retry arrives checks the tag at both issue
and admission. Refusal and silence authorize no change of format.
Only pending work retries, with increasing pauses up to five minutes.

Admission adds `rental` (the tag) to the guest's existing signed
`computerHistory.slots` entry. A second invitation for the same place
cannot admit another key, even after the first was removed. If the removed
holder already admitted a guest, its successor matches every signed slot
of that checkout before offering another. This includes ready and retired
guests that no longer need an invitation. The successor can resume or
confirm the same key. A new guest's
`waitsForActivation: true` allows the setup to mark its installer recovery
entry with `rental: true`. Activation removes that entry. Retirement with it
still present adds `unactivated: true` to the historical slot in the same
write, including on manual removal. Only this mark frees a retired slot.
All fields are optional. Missing evidence keeps the place spent.

An older image can start without waiting for its activation reply. For an
admitted rental with a matching installer recovery and no `rental: true`
in that recovery, a fresh authenticated `rental.guest` announcement from
the enrolled computer proves it started. The main closes the recovery
just as for activation. Neither a saved directory nor a broker heartbeat
can do so. The account holder sees the member and its recovery together
in one signed `SetupShared` document.

A rental installer saves one optional `installerClaim.sealedRecovery` in the
setup database. It uses the installer credential seal with the local boot
key and context `rental:<setup>`. The secret stays local. Reissued offers
reuse the identity and commitment without adding cancellation receipts.
Activation removes the seal. Adopting the signed roster also retires old
`installerCancellations` for that exact setup and boot key, leaving unrelated
receipts alone. A new main can send membership again to the
same provisional identity after checking its signed recovery commitment.
An interrupted activation can repeat that commitment in the existing
`recoveryCommitment` field. Older installers need an upgrade to resume a
claim across a change of main.

Account migration 0037 adds two integer flags defaulting to zero. The minute
job sets `rentals.join_alerted` in the same transaction that queues one
admin email for a paid sandbox still unjoined a day after creation. The
message gives only the sandbox ID and creation time. This flag lasts for
the sandbox, including across machine replacements.

The second flag is `rentals.can_cancel`.
The authenticated rental read can send `Kuvo-Rental-Cancel` with its setup ID.
For a matching setup and registered key the service remembers support before
answering, once per machine. A fresh attempt resets the flag. An older holder
continues with the original expiry-based replacement. During a rollback
with cancellation already pending, the earlier app receives no key to
reinvite. Settlement resumes when a capable holder returns. Only a capable holder
can leave a failed machine waiting in `checking_join`. The service expires
`invitation_until` and preserves the key and offer until confirmation or cancellation. A holder
away from the main uses the setup's scoped `addComputer` act with
`DELETE rentalOffer` and the public key. If the removed destination held
the only record of that invitation, the request adds `unbound: true`.
Then the main can close a rental offer but never remove a current member
or cancel an ordinary Add a Computer approval. Only a current main answering
`cancelled: true` lets it release a place. An older main refuses this act.
The authenticated bind accepts `cancelled: true` for that pending setup and
key. For a provisional member, `resume: true` can refresh the encrypted
offer for that exact identity without confirming a join or replacing a disk.
A holder that sees the activated member adds an optional `activation`
receipt to `/joined`. It uses the invitation envelope format with
`{setup, activated: true}` sealed to that boot key. The service reuses
the invitation column after `joined_at` is set and clears its expiry.
It returns the receipt only to a still-installing guest and drops it on
the first joined heartbeat or deletion. Earlier holders send none.
A guest that missed the final activation reply can finish only after it
has adopted its signed membership, with no work or credential handoff
pending. The receipt must come from a computer in that membership.
The same check applies to a new main resuming activation.

### Account settings

The server's external `account.sqlite` uses sequential SQL migrations and SQLite
`user_version`. Migration 0023 only adds the single-row `owner_settings` table.
An absent row means paid sales are off. Grants still work. The row records the opening mode
(`off`, `test` or `live`) and the start of feedback counting in Unix milliseconds.
A test opening never becomes a live opening. Older account binaries refuse a
newer database. The desktop and computer protocol are unchanged.

Migration 0039 records the originating store on each Creem checkout. Existing
Creem purchases and customer IDs predate live sales and belong to test.
Subscriptions and their pending work inherit the checkout's store. Grants work
in both modes. A grant taken over from test keeps the original checkout and
subscription IDs for enrollment, but is never read back from Creem again.
Accounts have separate test and live customer IDs. Webhook receipts are keyed
by store and event ID. `creem_stores` keeps at most two rows with the last
product IDs and a webhook secret digest for each mode. Use the same database
and build when [returning to test](../../account/README.md#return-to-test-mode).

Existing `rate_counters` rows with rule `feedback_received` have an empty subject,
a UTC minute and a count, retained for 30 days. Browser challenges use `web_`
IDs. Browser session hashes use the `web:` prefix, expire after 12 hours and
cannot authenticate as app tokens. Existing challenges and sessions keep their format.

### Vault permissions waiting for an answer

The grant intent and its existing grant message carry `itemRevision`, the revision of the
accepted item when the person answered. A replacement ends that intent even if its grants
look the same. Beta 105 and 106 skip the field. Without a revision a new allow needs
an unmodified item. A waiting change without a revision can still withdraw a
grant or narrow the same permission, also after a rename. An unchanged grant
can go from Own to Ask, or from a broad scope to a covered recipient with
no more access. Grant and scope stamps protect later decisions. A new allow
without a revision is never replayed by an updated computer.

### Usage waiting for the main computer

Starting with 0.8.1, the sender adds the boolean `setup_origin` to each event's properties
on delivery. Both versions read the open property map in `run/analytics/sent.log`. The
field stays out of `queue.jsonl` because 0.8.0 drops queued events with unknown properties.

`run/analytics/daily.json` can also hold `sharing`, a pair of the setup ID and the
last switch revision seen while sharing was on. Beta 105 and 106 omit it. A cached
switch supplies the starting point for an older file. A beta day's totals and waiting events without a reliable starting
point are discarded when the switch may have been off. The main advances the signed
revision on both changes. An on that skips a revision in that setup clears the
waiting events, failures, crashes and daily totals before sending resumes. This
can discard an extra batch if several people chose on. No clock comparison or
new setup value is involved.

### Settings imported during an update trial

In `box/settings.db`, the `opencode-trial` area of `setting` records the layout and
SHA-256 digests by setting from the merged 0.7.2 files. It exists only for a first
import during a trial. The import and receipt commit together. While Kuvo writes
a projection it also remembers the proposed digests so a stop on either side of
the rename is safe. Another trial takes only changed or removed settings. An
ordinary start retires the receipt. A settled beta home has no receipt and its
older files stay retired.

### Work Queue history

Optional fields `wordsByUser`, `assigneeByUser`, `statusByUser` and `deletedByUser`
remember the logical time in milliseconds of a decision that left the last 50
events. An edit or merge updates each field only when that decision outranks
both the saved one and the one still visible for that field.
A positive time means the person, a negative one an agent. The greater absolute
time wins against another retired or visible event, with ties going to the
person. The ordinary field stamp still travels with the edit for older peers.
An absent field leaves only the known history, as on beta 105 and 106.
Events already lost before upgrading cannot be reconstructed.

### Starting a missing Work Queue empty

The local app can check eligibility at `POST kuvo/work-queue/start-empty` with
`confirm: false` before offering Start Empty. Only `confirm: true` starts it.
Only the sole computer in the setup can accept it. It rechecks for a missing
database and an empty inventory under the writer lock, then clears the existing
missing flag in the database. The receipt stays in place. No format change.

### Rebuilding the Vault's local records

`POST kuvo/vault/rebuild` is local to the app and requires an unlocked Vault
and a complete current signed list. Both the preview with `confirm: false` and the
confirmed rebuild return `unavailable`, a count of distinct items that cannot
be opened locally at that point. It includes unmatched local value IDs and
missing copies due here, including those that can still arrive from a peer.
The local Mac helper lists IDs only via the proof-protected `/vault/ids` call.

Only `confirm: true` publishes a replacement. Its signed heads are checked and
flushed in `box/vault/rebuilding.db` first. The database and SQLite side files
move together via `box/vault/setting-aside/` to `box/vault/damaged/` (numbered
on later rebuilds). A new pair of signed heads uses the existing redo protocol
above the remembered generations. Local pauses still apply. A sole computer,
or the named keeper of a local-only item, can match its value by authenticated
ID, exact fields and SSH public key. When the signed revision is still waiting
in a sealed change, only settling that change can install the password. A
different authenticated local revision stays without the list’s permissions
so a restored main can still receive it. Shared copies with no local proof
of revision return through ordinary requests.
Only the signed list can supply permissions for matched items. Unlisted local
items with intact metadata return without permissions. Rebuilding leaves all
values in place, including those it cannot match.

A later start keeps the newest archive and retires older ones only if SQLite
can verify the current schema version, integrity and an empty pending table.
Unreadable copies, nonempty journals and unknown files stay with the Vault.
The sealed pending change can be the last place a password exists.

### A waiting integration key that conflicts with a command grant

A rejected replacement uses the existing unlisted local item format with a new
ID, the proposed revision and no grants. Its durable intent retires only after the
typed value is safe. A restart recognizes that revision. The setup list, its
permissions, peer replies and older readers are unchanged.

### A look changed in chat

A sealed held edit can carry `change.look.agentBase`, the original look and at most one unacknowledged replacement, inside the
existing change map. It waits for `bots.agent-look`. The owner checks it under the edit lock
and saves the usual look, material and paint. The original and replacement looks use the same
color and paint as Undo. Explicit `flat` and `paint: "graphite"` let Undo clear a material
or restore graphite. No new file is kept.

### Held bot edits during a change of computer identity

A record in `run/bots-held/`, including `refused.json`, may carry `nextSeal`
beside `seal` during renewal. The existing seal still covers the original edit.
After verification the new identity signs that edit with a stop reason, so
changing the link stops it even if Kuvo closes before recording the reason. Finishing or writing again leaves
the original single-seal shape that beta 105 and 106 read. Unreadable records
and those whose seals cannot be verified move intact to `run/bots-held/set-aside/`,
numbered on collision. Nothing goes to a peer.

### Subagent state of a native thread

In `messages-v1.sqlite` the additive `subagent` table has one row per owner and
child ID. Its integer `position` preserves insertion order without renumbering
survivors on eviction. When inline entries from a rollback coexist with rows,
the inline entries are newer and the latest 100 survive. Missing rows are
logged and the conversation continues with what remains. The thread slot in `agent.json` has a small `subagentRows` reference
for each map. Rows commit before the reference appears. Fresh threads get new
owners, and rewinding drops the reference. Retired rows can be reclaimed after
the new state is saved and all rows go with the conversation. The existing
`claudeSubagents` and `codexSubagents` objects are still read, kept inline on
older transcripts during a trial, and always packed inline when moving to
another computer, including beta 105 and 106.

## Starts for queued work

One `wake-delay-v1` copy in each sleeping computer’s `run/peers/<key>/copies.db`
records the backoff step (at most seven), the highest queue number covered,
last contact, local request time and earliest next try in milliseconds. A new
publication or later contact starts the sequence over. An older record covers
unnumbered work. A clock rollback moves the delay to the new clock once.
Older releases ignore this copy. Removing the computer removes it. It contains
no work and cannot request a start on its own.

The unsigned decimal counter in `run/outbox/order` assigns one publication
number to a remote draft or outgoing message. The kernel lock on
`run/outbox/order.lock` spans publication. Gaps are safe. The optional
`queueNumber` lives only in the draft or letter on this computer. Earlier
readers ignore it. Older letters without numbers keep their timestamp order
ahead of new letters. Neither a retry nor an edit assigns a new number.
