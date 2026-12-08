# Storage and message version inventory

Every file family Kuvo keeps on a computer, and every message family on the wire, with the rule that decides whether an older or newer box may read it. Read it before you change a stored file or a message shape. A test (`box/crates/kuvo_store/tests/storage.rs`) and the compatibility checks (`protocol/conformance/compat/current-checks.mjs`) read the family names in the first table, so keep that table's first column exact and in order, and keep the two table headings below as they are.

Scope: the computer's Kuvo home, external backup storage and the box's public protocol. A build string, ID, timestamp, revision, cursor or encryption algorithm is not a schema version.

How to read the "Rule" column:

- **v1 / v2** (versioned): the file carries its own marker. The reader checks it before using the bytes, refuses an unknown version and leaves those bytes untouched. Writers add the marker as an additive field, so the previous release still reads the file.
- **Folder**: no marker of its own. Only the folder layout version (below) covers it. Readers pick known fields and ignore the rest.
- **External**: another program owns the bytes (engine, provider, Chromium, OpenSSH, the OS). Kuvo does not version them.

## Stored formats

| Family | Where | Rule |
| --- | --- | --- |
| Link state | `run/link.json` | v1. The reader adopts the legacy shape and checks the version before changing it. |
| Signed documents | `run/link.json` documents, leadership history, signed exports | Signed v1, `n` orders revisions. Local and wire readers check the version before trusting the signed bytes. Later layouts add leadership certificates, standby delegation (`run/setup-lease.json`, `setup-takeover.json`) and the signed shared-save proposal and receipt. |
| Phone trust and sync | `run/phone-trust.json` | Folder. The signed membership and phone lists inside are v1. |
| Setup discovery and welcome | `run/setup-card.json`, `run/welcomed.json` | v1. A card with a future version refuses discovery, so it is never mistaken for an empty computer. |
| Mac link and remembered machines | `run/mac-link.json`, `machines.json`, legacy `phone-link.json` | Folder. Readers default missing settings and accept legacy connection fields; the top-level machine array is shared with legacy desktop writers. |
| Peer directory and reach | `run/{agents,mac-agents,peer-agents,peer-reach,peer-reach-checked,reach-again}.json` | Folder. The authenticated exchange is v1; the on-disk rosters and caches are unmarked. |
| Add, reinstall and seed | `run/{adding,keep-up,machine-helper-job,seeded}.json`, `updates/installed.json` | Folder. Launch scripts, helper and staged installer share these journals and the installed-release receipt, each with its own reader. |
| Work Queue ledger | `run/work-queue/numbers.json` | v1, written under the allocator lock; an unsupported version is refused before allocating. Tracks the leadership epoch and accepted allocation revision installed here. Local leases and usage live in the same file. |
| Work Queue categories/status migration | `run/work-queue/{model,categories}.json`, `before-statuses/` | `model` has format v1 beside `model:2`; both are checked. Categories are frozen version-0 input, kept byte for byte in backups. |
| Computer enrollment history | membership and its `run/link.json` projection | Layout-versioned. Ordered computer records, setup-scoped fingerprints, previous membership keys and retired signing keys replicate through accepted setup backups. Re-enrolling makes fresh keys and never restores a retired credential. |
| Computer removal delivery | accepted membership; wipe journal and acknowledgements in `run/link.json`; `run/wipe-preparation/` | Layout-versioned. Delivery uses a fresh challenge and the current primary's signed instruction. Journals and acknowledgements are machine-local; only the operation and choice hash of a pending preparation replicate. Private preparation journals stay out of backups. |
| Retained work after unlink | `releasedWork`, `releasedDatabaseWork`, `releasedScopedWork` in `run/link.json` | Machine-local. A projection rewrite while becoming standalone must not mark the computer occupied. Older boxes keep reading the historical hashes. |
| Encrypted backup archives | disk `kuvo-backups/<source>/<point>.kuvo`; SSH `~/.kuvo-backups/<source>/<point>.kuvo`; relay `~/.kuvo-backups/relay/<setup>/<owner>/<source>/<point>.kuvo` | `KUVO backup 1` magic, authenticated with source and point. The source owns its archives and a deposit can outlive the box's removal. A relay receiver holds only ciphertext under accepted membership. Backups never contain other backups. |
| Relay backup upload reservations | `~/.kuvo-backups/relay/<setup>/<owner>/{.upload.json,.upload.partial}` | v1, read with validated unmarked v0. The receiver writes it under its store lock. Unsupported versions are preserved and block allocations that cannot count their size; published archives stay servable after a rollback. |
| Offline edit proposals and recovery | `run/owned-data/edit-{outbox,snapshots,deletions,departures}/` | One format-1 record family each (layout 7). Pending drafts and recovery text are local, cached owner views are replaceable, compact item-ID fences belong with the owner's queue. A handoff leaves an ID fence on its former computer. Accepted history and receipts travel with the items, `bot.json` and signed setup entries. |
| Work Queue items and history | `run/work-queue/queues/<owner>.json` | v1 owner file, also from the status migration. Known fields are normalized, corrupt files are set aside, queues of unfamiliar owners and unknown versions stay on disk. |
| Work Queue labels, delivery and receipts | `run/work-queue/{labels,acted,seen,queues-carried,queues-scanned}.json` and journals | v1. Writes and expiry keep explicit future records. |
| Managed attachment files | `run/work-queue/files/`, session attachments | External. Byte streams; type, name, hash and size live in the owning item or transfer manifest. |
| Engine database | `data/opencode/opencode*.db{,-wal,-shm}` | External. The engine owns it and its migration history. |
| Conversation metadata and queue | `run/{queues,typed-sent}.json`, agent session data | Folder, plus v1 on queue entries, waiting message bodies, carry/scan/typed-send receipts and bridge session metadata. Deleting, resuming or moving checks the waiting format before removing or replacing a payload. A queue's limit details (`limitStop` account, model, tries), `probes` and `waitsForYou` are additive: an older box keeps them and shows the queue as paused, with Resume. Transcripts are unmarked. |
| Coding agent native storage | `agents/` native homes and instances: provider auth, Claude/Codex JSONL, Cursor chats, Antigravity SQLite/Protobuf | External. Kuvo reads what it understands and leaves native migration to the provider. |
| Letters, receipts and calls | `run/outbox/`, `run/{letters-seen,refusals,told,served,sent,rows}.json` | Folder. Letter IDs and timestamps give deduplication and replay protection; the exchange is peer-mail v1. |
| Pending work and work status | `run/{asks,answers,awaited,background,decided,homes,oversight,reviews,started-elsewhere,stopped,unanswering}.json`, session notes | Folder. Shell and helper readers also read some of these. |
| Bot metadata and edits | `bots/<id>/{bot,settings,kit,job}.json`, `run/{bots-held-taken,bots-left,deleted-there,edited}.json` | `bot.json` and the kit carry `kuvo:1`; edit and spool state is unmarked and merges by field timestamps. |
| Bot text and ownership markers | `bots/<id>/{MEMORY.md,memory/,memory-brought,memory-sort,notes.md,session,directory,via}`, workspace, skills | Folder. User Markdown and workspace files are external: the user and their tools own those bytes. |
| Wake-ups and watches | `wakes/`, bot schedules, `wakes.json` | Folder. The box and the shell keeper both read them. |
| Group chats and bridge delivery | `groups/<id>/{group,messages}.json`, `pending-memory.json`, `agents/{peer-memory,peer-turns,peer-outbox,peer-work}.json` | `group.json` and group settings carry `kuvo:1`; the reader skips newer records. Transcripts and peer spools are unmarked. |
| Projects and worktrees | `box/{projects,worktrees,found-folders,folders}.json`, Git worktrees | v1. The project list checks its `version:1`; worktree records and first-seen paths write v1; the rehome folder list has a v1 header entry older readers skip. Git owns the worktree layout. |
| Git preferences and backups | `box/git.json`, per-repository backup objects and refs | v1 migration record. Git objects and refs are external. Settings embedded in engine configuration follow its schema. |
| Artifacts | artifact index and content-addressed copies; the Library index and thumbnails | v1 on the append-only index, its compacted lines, the storage budget and the Library log. The loader refuses unsupported lines before compaction or cleanup. Thumbnails are rebuilt from the files; content keeps its own format. |
| Search database | `session_search.sqlite` | External. The engine owns the schema. |
| Moves and handoffs | `run` move journals and receipts, archives, attachment bytes | v1 on journal, outcomes, ownership receipts, routing hints and peer notices. Bundle manifests are read at v0 to v3; the writer uses v1 for plain bundles, v2 with session notes, v3 with replay evidence. Tar and attachment bytes keep their external encodings. |
| Computer settings and local tools | `box/{settings,settings-flows,pages,work,auto,approval,commands,permissions,permissions-later,models,model-names,kuvo-models,compatibility}.json`, `box/work-queue-preferences.json` (formatVersion 1), `box/marketplace/removed-here-v1/<id>`, `box/marketplace/refusals-v1/<id>` | Mostly Folder. Bundled bot words use a validated `kuvo:1`; other bundles follow the release. Refusal files hold only fixed non-secret words. |
| Engine/plugin/MCP configuration | `config/opencode/`, `box/kuvo-settings-v1.json`, `bin/{integrations,integrations-mac,mcp-catalog,bot-kit,bot-words}.json` | Kuvo's typed v1 settings record is migrated once from legacy engine settings and projects only shared settings when the engine starts. Engine, plugin and provider files are external. Integration settings stay out of backups: they can hold inline credentials and absolute paths. |
| Local fences and audit | sandbox allowed list, policy JSON, audit JSONL, Ask First decisions, broker receipts | Folder; the permission-helper process note carries `v:1`. Policy, audit and decision readers change together so a refusal can never weaken a guard. |
| Personalities | `bots/personalities.json`, legacy `personalities{,-removed}.json` | `kuvo:1`, gated on live writes and staged import. Edit versions and tombstones order merges. The wire document is signed v1. |
| Time zone | `time-zone.json` | `kuvo:1`; the parser declines an unknown marker. A change count orders accepted changes. |
| Vault key wrapper | `vault/key.json`, `vault/unlock.key` (32 raw bytes; Linux and Macs without Kuvo Helper) | `v:1`. An unknown version cannot unlock the key. Releases before `unlock.key` do not read it. |
| Vault integrity records | `vault/{items,grants}.json` | Signed envelope `v:2`; legacy plain JSON is still imported. The generation counts integrity, not schema. |
| Vault values, activity and pause | `vault/values/`, `activity.jsonl`, `paused.json` | Activity lines write v1. The signed pause envelope is gated on `v:2` and accepts older ones. Sealed value files have their own encryption contract. |
| SSH trust and agent sockets | `known_hosts`, local agent sockets | External. OpenSSH owns them. |
| Sign-ins and integration credentials | managed account index and agent homes, `box/keys/`, integration key files, Mac Keychain | The accounts array has a v1 header older readers skip; ended sign-ins write v1 and refuse unsupported records before Disconnect. Provider stores and Keychain are external; key files are opaque. |
| Plan limits and usage readings | `agents/usage/` caches, `limits*.json`, `usage*.json`, call summaries | Folder. The peer exchange is v1. |
| Cursor fallback cache | `agents/usage/cursor-history` | `version:1`. An unknown version is discarded and rebuilt. |
| Usage settings | `agents/usage/settings.json` | `kuvo:1`, gates opening and saving. Field stamps order merges. |
| Insights SQLite | `agents/usage/insights-2.sqlite{,-wal,-shm}` | `user_version` 1; other versions are refused. `insights-2` replaced `insights.sqlite` in a one-time move done at a quiet time after the release is confirmed, never while it can be rolled back. Records older than 40 days fold into `insight_rollup` and `insight_folded`, tables beside the schema, so an older box opens the file and ignores them. Rollups are not re-priced or sent to other computers: a computer that joins later gets the others' records for 40 days only. |
| Browser profile | `browser/` Chromium data | External. Kuvo keeps the profile local and pins the browser build. |
| Browser history and settings | `history.json`, `visits.jsonl`, `clear-sites.json`, settings, icons | Folder. Icons are opaque image bytes. |
| Desktop settings | `desktop/` preferences, remembered connections, macOS preferences | Folder. The macOS preferences container is external. |
| Runtime rendezvous | `run/{engine,bridge,serve,keeper,tools,host}.json`, `*.pid`, `*.version`, sockets | Box server and bridge writers stamp v1 and the primary readers gate it. Others are unmarked, and build and release values are descriptive. Readers verify PID and command before trusting a process. |
| Runtime markers and locks | `run/{stopped,paused,attached,serve.needed,work-awake.json}`, lock directories, replacement tokens | Folder. Presence, timestamps and ownership, checked by the matching keeper. |
| Repair and update state | `run/{repair,update,engine-swap}.json`, `update-trial`, `updates/rollback/` | Folder; the bridge handover plan and the program and engine drain records are format v1 (layout 18). Shell inputs must stay readable by the rollback binaries. |
| Installed release | signed `boxes.json`, `box-<version>.tar.gz`, extracted manifest | Signed `kuvo:"box/1"`. The pack is checked by size and hash and is never installed if verification or the engine compatibility check fails. |
| Rehome journal and staged trees | rehome record, path plan, data copies, backout, counts | The journal decoder requires `v:1`; step names checkpoint the move. The 0.5 to 0.7 import runs as a registered step. The run-wide count map is compared key by key by old readers, so never add a top-level numeric marker to it: it would fail a resumed move. |
| Logs and disposable caches | `run/*.log`, diagnostic JSONL, downloaded pricing/model/package data | Folder. Readers tail text, tolerate a cut final line, or rebuild the cache. Upstream content is external. |
| Legacy Mac source | legacy app preferences, JSON and bot/group/letter files named in `PROTOCOL.md` "For released Macs" | The staged importer knows each historical layout, writes into staging only and never rewrites the source. These retired layouts have no marker. |

## Message formats

The route schema in `box/crates/kuvo_protocol` is the route index; `box/test/fixtures/routes/` holds endpoint examples. The relay protocol's type byte, the encrypted link type byte and each mail discriminator are separate from schema versions.

| Family | Rule |
| --- | --- |
| WebSocket relay | Fixed binary opcodes and lengths, unmarked. Unknown opcodes from the relay are skipped. A new frame version needs relay negotiation and neighbouring client readers before anyone writes it. |
| Link framing and handshake | Noise IK with a v1 prologue; the host closes on a future hello. |
| Encrypted session messages | req/res/data/cancel/ping/pong and stream frames inherit the negotiated session v1. |
| Peer mail and legacy Mac mail | Authenticated JSON in Noise K mail v1. All `mailFor` messages are stamped, and unsupported mail is refused before dispatch. The subkinds below inherit it. |
| Signed document payloads | Peers, phones, personalities: signed v1 plus revision `n`. Unknown schemas are rejected and signed bytes are forwarded unchanged. |
| Document exchange | digest/give/ask/part and phone resync inherit peer mail v1. Readers compare digests, verify parts and authenticate the finished document. |
| Work Queue peer exchange | Summaries, asks, claims, forwarding, handoff records and receipts inherit peer mail v1. Unknown subkinds do nothing. |
| Agent seat mail | turn/state/result/steer/stop/drop/work/held/report/memory via `seat` inherit peer mail v1. Receivers dispatch by seat kind. |
| Usage and Insights peer mail | Limits, plan reset, usage history and settings, Insights pull/page inherit peer mail v1. |
| Fleet release mail | want/metadata/none/part inherit peer mail v1. The embedded release manifest is verified (`box/1` and signature) before any part is taken. |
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
- Layout steps are additive so builds from before the marker can still use the folder in a rollback. An incompatible disk format uses a separate path older binaries never read, rewrite or clean up, and its upgrade must test: the old reader at the old path, the new reader at both paths, and an interrupted upgrade and downgrade with the new bytes intact. Use an additive v1 at an existing path only when the previous reader gives those bytes the same meaning.
- Folder versions govern disk layout only and never cover message formats; external bytes keep their native encodings.
- A route can answer HTTP 409 with `unsupportedFormatVersion` when a local record blocks the operation; screens should show the format, which computer or file refused, and retry or update. Mail refusals only reach the receiving box's log.

## Rules for readers and receipts

The first effectful reader of a socket, command, signed envelope or archive checks its own version before any effect. An explicit future version is refused and its bytes are held untouched, never rewritten or cleaned up. Unmarked input means the deployed contract.

- **Commands and files.** `box route`, setup JSON, settings and credential seeds, installer join and cancel codes, release envelopes (`box/1`, before staging), repair and update records, the helper job journal and `host.json` check their version before any key write, folder adoption or process action. Deployed token prefixes (`guarded-` plus 48 hex, `kuvo-add-1.`, `kuvo-cancel-1.`) stay byte-for-byte compatible. Recovery that meets an unknown or truncated record holds and logs.
- **Resident launch.** The keeper and Kuvo Helper launch `serve --resident` from the selected release ([resident launch](one-client-process.md)). The `bin` link switch is atomic and keeps the previous target; rolling back to a split release restores its discovery and demand records.
- **Routes and sockets.** Box routing and the bridge check the route-version header, and the box rechecks a new bridge at a handover. The browser keeper checks its control record before accepting a key and on every dispatch; the media header carries a version; CDP and JPEG keep native formats. The vault holder checks the keyed hello and each request and answer.
- **Replay fences.** A forwarded or retried act leaves durable records so a retry cannot run twice: an origin fence on the forwarding box (machine-local, pinned to the original destination) and a claim or outcome on the accepting service, keyed by setup and device operation. Ownership and authorization always come from the receiving adapter. An unanswered claim stays ambiguous; a new primary that can only prove an earlier-epoch claim refuses the repeat.
- **Typed drafts.** Outcome lookup belongs to the draft's original accepting box; owner resolution follows only the setup's accepted replacement chain, never a session move. A move carries the replay fence, not the outcome, so the old draft route cannot run the same draft at the destination. Bytes without a provable address gain no inferred issuer.
- **Move evidence.** A bundle with replay evidence is manifest v3, and a single handoff with evidence uses the `evidenceHand` message, so old readers refuse or withhold it. Fences are durable before the held move is acknowledged and may outlive a canceled move. A conflicting independent decision blocks arrival.
- **Submission discovery.** Receipt paging uses a machine-local, rebuildable SQLite index of addresses (no payloads or decisions), outside backups. Canonical records are reopened to verify authority, digest and outcome. While evidence is still indexing, a move holds and discovery returns a partial page; a missing responder or issuer change keeps the answer incomplete and the reader retries the same position. Discovery never dispatches the original operation.
- **Relay reservations.** The reader adopts an unmarked reservation only when it matches the source and point, and keeps future journals and partial bytes.

## Notes and offline edits

- Offline proposals carry plain text: session text notes (`run/work/notes/<session>.ordinary.json`), Work Queue notes (`note:<id>`; a legacy note gets a stable ID on the first revision-aware read) and item descriptions (`body`).
- The serving box queues the proposal under its setup and operation ID. The owner reloads state and checks membership, ownership and device authority before writing. A completed operation replays its saved receipt, written with the accepted text under one lock. A legacy receipt keeps its original reply key across rollback or a queue-only move.
- Merge stores accepted hunks against the proposal's base, with operation IDs on insertions: distinct IDs keep two equal insertions, history without provenance is kept once, a competing rewrite keeps both wordings, and an alternative over the text limit stays in draft recovery. Large comparisons split on tokens unique to each side, share a 1,000,000-cell budget and cap at 1,000 hunks; past a budget the span stays one replacement and the user may get an explicit choice. Refining stored hunks never changes an issued receipt.
- At most 32 base snapshots are kept inside the 256 KiB history budget. Deleting a note compacts it to a tombstone with its receipts. If a deleted coding-agent session cannot be confirmed by its backend, the edit is held for the owner.
- A move bundle with notes needs manifest v2 or later. The receiver holds it until the ownership switch, rollback removes only that bundle's note files, and the source retires its copy after the destination acknowledges.

## Managed files in backups and moves

- The session attachment store owns the regular files under the box and Mac attachment roots; expiry and deletion stay with it. A Work Queue item's file list defines its promised files and sizes. Capture hard-links (or copies) listed files under the queue writer lock (queue files are replaced whole, never written in place), then reads and hashes them after releasing it. A missing, non-regular or wrong-size listed file fails capture; items without a list use the ordinary file walk; a soft-deleted item keeps its undo files while ownership allows.
- Only the engine and Insights databases are snapshotted as SQLite. Attachments are opaque bytes whatever their name.
- A move inventories both attachment roots for the root session and carried children, plus managed references in exports and waiting prompts. Each file has its own identity, size and SHA-256, and a missing managed reference blocks the move. Installation assigns an absolute path under the destination session's attachment folder and rewrites known paths in engine exports, bridge transcripts, session metadata and the waiting queue: in generated notes only absolute-path lines of the final attachment block change; bare prose paths and provider-private native files keep their text. Moved payloads are exempt from the 14-day upload cleanup.
- A payload-bearing or prepared-removal move needs a peer that acknowledges byte verification and format-aware relocation. The destination re-checks bytes at activation and on replay after a lost reply, and an interrupted import clears only its own files.
- Wipe readiness binds the current names and bytes, and is re-checked by a fresh check just before erasure; a missing or changed file withholds the erase, and an incomplete export stops in review without a wipe grant. The readiness hash has its own domain. An updated primary withdraws unversioned grants rather than resending them; the withdrawn generation still accepts a late authenticated completion, while cancel and revise stay closed because the grant may have reached the source.
- Restore stages files at their logical addresses, upgrades the layout, then reads the same inventory. Legacy archives restore the bytes they have and report missing or short queue payloads.

## Insights origins

- Each Insights event keeps its original key, computer and observed account, so a retired computer's history survives. The link publishes historical origin keys and labels from accepted computer history; removal saves the display name (older retirements fall back to a rename, a removal record, or the key prefix). Coverage and plan-limit readings, the peer envelope and every page sender still need current membership.
- A change in the historical origin set restarts each peer stream at zero; the serving peer includes its export eligibility in the stream epoch. An accepted origin wins a duplicate-key conflict, historical copies prefer complete observations, and an observed account, once set, stays pinned.
- Paired restore admits only origin keys accepted in the current setup. A populated replacement merges by event ID in one SQLite transaction and keeps its own sync state; a fresh restore drops rows without an accepted origin. A pre-enrollment alias has no authenticated binding, so the restore journal gives the replacement a fresh fallback tied to its membership. If SQLite rejects reconciliation the archived index is held for review. The restore approval proof excludes display names so the previous version can still verify it.
- An Insights detail asks the box for the conversation's current destination (accepted ownership, moves, current roster); a backup match alone does not prove a conversation was restored.
