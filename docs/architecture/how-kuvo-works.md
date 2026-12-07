# How Kuvo works

Current on 22 November 2026, with source references updated for the Rust box.
The remaining work from the November simplicity check is listed below.
The Rust box treats OpenCode as an independently installed and updated coding agent; references
to the engine in the TypeScript update path are historical compatibility only.

Every computer runs the same **box**: the engine, the coding agents, their conversations, bots and
wake-ups. Each box works on its own, with no client connected. One of them is the **main
computer**, which alone decides what the whole setup shares. **Clients** (the desktop app, the menu
bar) show what a box says and ask it to change things. Computers reach each other through
**Kuvo's relay**, end to end encrypted, so the relay can't read what they send.

**Marked** rows have one current mechanism, plus an older one still beside it.

| Concern | The one mechanism | Where |
|---|---|---|
| Who's the main computer | A 60-second lease at Kuvo's relay. The main renews it every 10 s. When it lapses, another computer claims it: always-on computers at once, the rest a minute later. The new main signs a certificate for the next epoch, and the rest follow. A main without a fresh lease pauses setup-wide changes and says so, unless it's alone in its setup, where nothing could take over. A new setup starts in this model, epoch 1's certificate and checkpoint signed as it's made. **Marked:** setups that haven't converted keep the old model's branches. | `relay/src/leases.ts`; `box/crates/kuvo_setup` |
| Shared data | The main saves setup-wide values alone: membership, devices, settings, personalities, labels and the user's custom subagents. It publishes them as one signed copy. Members keep that copy, so whoever takes over starts from it. | `box/crates/kuvo_setup`; `box/crates/kuvo_store/src/declarations.rs` |
| Updates | The Rust keeper checks the installed release channel every five minutes, prepares signed releases beside the running version, and independently switches at the signed release time or when ready thereafter. The resident only reports status and retains authenticated legacy installer repair. Mixed versions work; an away computer catches up when it returns. No peer update packs or main barrier. See [Updates that cannot get stuck](updates-unstoppable.md). The desktop app updates itself through Sparkle. | `box/crates/kuvo_keeper`, `box/crates/kuvo-box/src/updates.rs` |
| Where logic lives | The box decides, and clients draw. One set of routes serves every client, and a feature list says what each box has. | `box/crates/kuvo_server`, `box/crates/kuvo_protocol`; `protocol/PROTOCOL.md` |
| Who owns a conversation, bot or group, and how others find it | The computer it lives on. A move hands it from one computer to another, and only those two take part. "Where does this live?" is one rule, in `ownerOf`: here, if this computer has it (its session list, bots and group chats); else where this computer's move journal sent it; else the one computer that says it has it. Each computer announces every record it has (`owns`, digests of the IDs). A request that reaches the wrong computer goes on to the owner, or the client is told where the record is. **Marked:** letters and the agents list still find a peer's conversation their own way (`peerOf`, with `moved` notices). | `box/crates/kuvo_peers`, `box/crates/kuvo_move` |
| Running agents | OpenCode runs provider-model sessions through its own installed program. The resident starts it on demand. The resident’s agent adapters run Claude Code, Codex, Cursor, Grok and Antigravity. Each agent's process runs under a **holder** of its own. A resident on its way out (an update, a release switch) lets go of every holder, at work or between turns, and never stops one; only the new resident attaches, and takes each up where it is. The tools relay keeps its port and keys, so a held agent's tools keep working. The box keeps each session's queue. | `box/crates/kuvo_agents`, `box/crates/kuvo_engine` |
| How clients reach Kuvo | One process per computer (`kuvo-box serve --resident`) answers three ways: the local app over loopback HTTP (password in `run/serve.json`), SSH (`bin/kuvo-start route-to`, which runs `box route-to` on the native box and passes it to that process over a private socket), and the relay (Noise sessions). The app uses only local HTTP and the paired relay; the SSH route remains for older clients. All three go through one dispatcher. **Marked:** the split launch (`run` plus `serve --kept`) and the plain `box route` over SSH are still kept, with an engine-picking fallback only for older installations without the keeper launcher. | `box/crates/kuvo_server`, `box/crates/kuvo-box/src/serve.rs`; `gpui/kuvo_box/src/transport.rs`, `local.rs`, `ssh.rs` |
| Getting between computers | Peer mail: messages encrypted with Noise between computers' keys, which the relay passes on without reading. A computer is added over SSH or with an installer code. Big things go as mail in parts: moves. | `relay/src/relay.ts`; `box/crates/kuvo_peers`, `box/crates/kuvo_setup` |
| Keeping Kuvo running | The Rust keeper on every computer starts and watches the resident box. The resident schedules wake-ups and requests engine starts. Browser clients and tools start the browser when needed. On Linux an `@reboot` line starts it. On a Mac, Kuvo Helper starts it: a signed launch agent, which also holds Keychain access. | `box/crates/kuvo_keeper`, `box/crates/kuvo_setup`; `mac/helper/Sources/KuvoHelperKit/BoxHelper.swift` |
| Stored data and formats | Everything is in `~/.kuvo-code`. Each kind of data is declared once, with its owner, backup and restore. Each file carries a format version. A change older builds can't read goes to a new path, so going back a version always works. **Marked:** a folder layout number, with 20 empty steps and 12 readiness checks, still sits beside this. | `box/crates/kuvo_store` |
| Backups and wipe | A daily backup, and one before a wipe, each kept 30 days, to a disk or another computer, with restore. **Unlink + wipe** is one accepted removal: access ends at once, and the computer erases only after its backup and planned moves are verified. | `box/crates/kuvo_setup` |
| Secrets | The vault. A Mac keeps values in the Keychain, through Kuvo Helper. Other computers keep them in encrypted files, whose key is in DPAPI on Windows and in a file only the box's account can read on Linux and a Mac without the Helper ([vault-08.md](vault-08.md)). Coding agents keep their own sign-ins where they always do. | `box/crates/kuvo_services/src/vault`; `mac/helper/Sources/KuvoHelperKit/HostKeychain.swift` |
| The browser | Each box runs its own Chrome for Testing, kept by `kuvo-browser.js host`. Agents browse with its tools, and clients watch and use it live in the side panel. An idle tool connection lets Chrome close, and the next browser operation reopens it. | `box/resources/browser`, `box/crates/kuvo_services/src/browser`; `gpui/kuvo_box/src/browser_view.rs` |

Custom subagents live in the main computer's signed shared library. A computer imports its
old OpenCode definitions once, using its running agent only if one is already available;
otherwise it reads the saved configuration. Late imports add missing names, not ones the
user has removed. The accepted copy on every computer supplies the native definitions
for each coding agent. OpenCode receives the same library through its launch configuration,
not as the authority for the library.

## Features on top

- **Undo:** each coding-agent message keeps its project files for seven days on the computer
  it runs on. The same computer stages the conversation cutoff and restores the files; see
  [a week's Undo history](undo-snapshots.md).
- **Bots:** a bot lives on one computer, its home, and moves the way a conversation does (`box/crates/kuvo_work/src/bots`). Its memory, `MEMORY.md` and `memory/` in its folder, is the same whichever agent runs it: the box gives it to every agent (see [A bot's memory](bot-memory.md)).
- **Wake-ups:** each box fires its own sessions' and bots' wake-ups, with no client connected (`box/crates/kuvo_work/src/wakes`).
- **Work Queue:** each item belongs to its queue's owner and is kept by the main, like labels; every other computer keeps a read copy, counted per main term, and makes its writes on the main, holding them while it's away (`box/crates/kuvo_work/src/queue/copies.rs`, `items/main_writes.rs`; #5340). A computer that kept items of its own from before sends them to the main once, with their files (`items/moving.rs`), and sets its old files aside where they were; until it has, the others show them from its last summary (`told.rs`). Numbers come from the main's ledger, and the relay lease keeps the highest one given out. On disk each item is a file of its own (`queues/<owner>~<id>.json`, `storage.rs`); in memory the box keeps every file as it last read it (`memory.rs`), one copy for all its readers and writers, so a change reads and writes only the items it changes. Writers take the queue's lock (`.lock`) one after the other in the box's own line (`LineLock`): it waits with a limit only for another program's hold (a Kuvo being updated, a restore). While the box holds the lock nothing else writes the queue, so what it checked when it took the lock stays true for the hold, but for what it writes itself. A hold of a second or more is logged with what held it and for how long (#5701).
- **Kuvo Account:** one account for a setup, held by its main computer, for rented sandboxes and the work licence. The desktop draws the account routes and the Computers list; no bearer reaches it. The flow uses a stand-in until the payment and provisioning integration is enabled. See [Account and rented computers](account-plans.md).
- **Skills:** Kuvo’s own skills are shared with every computer and delivered to its coding agents; the editor keeps unsaved work on the writing computer. See [Skills](skills.md).
- **Coding-agent accounts:** an account is one agent pointed at one folder on one box. The first is the agent's own sign-in, and the agent renews it and reports its usage itself (`agent-accounts.md`; `box/crates/kuvo_agents`).
- **Usage:** each box reads its own accounts and tells its peers, so every box lists them all. The menu bar shows the limits (`box/crates/kuvo_services/src/usage`; `mac/helper/.../MenuBarItem.swift`).
- **Insights:** each box keeps a SQLite index and swaps pages of usage metadata with its peers (`box/crates/kuvo_services/src/usage`). It keeps only what a view reads: a year of usage, and 40 days of the coding agents' own calls (the usage history's 35); a Kuvo turn begun before the calls let go is settled, its records kept as read. Records older than 40 days are folded into quarter-hour rollups that every view reads as it read the records (`insight_rollup.rs`, #5599): a conversation's list of calls stops there and says so, and the folded records' keys are kept so none is taken in again. Rollups are made only once the release is confirmed, in tables an older box never reads; they keep the prices they were folded with, and stay on their computer (a computer joining later gets 40 days of the others'). A record's body is stored without the values its columns hold (`insight_slim.rs`), in `insights-2.sqlite`: the older `insights.sqlite` is moved there once at a quiet time after the release is confirmed (a rollback while on trial leaves it in use, with nothing lost), then removed. Older rows go in small batches while no turn runs, and the file is compacted once 30% of it is free (`insight_keep.rs`).
- **Library:** each box keeps what was handed to you there and mails the metadata to its peers. The nearest box filters and combines its kept copies (`box/crates/kuvo_services/src/library`, `box/crates/kuvo_peers`).
- **Delivery:** the desktop shows sends immediately and hands each to its box once; the box keeps and retries it, and says where it is (`deliveryLine`). The desktop offers the same ID again only after its box never answered, once that box is heard from. The box settles interrupted sends and the resident keeps queued messages across restarts. The shared event line carries merged session, waiting and queue lists for clients that subscribe to them. See [Message delivery](message-delivery.md).
- **Help for agents:** the Rust box embeds the release's app-label map generated from desktop
  and box drawing declarations, and the pinned website guide. Every native Kuvo MCP server
  offers `kuvo_help`; it searches these offline and returns allowlisted local setup facts.
  It doesn't open a view or make changes. See [the help corpus](../../box/help/README.md).
- **Side panel:** files, terminals, Changes and the browser. Each is a box route that the app draws (`box/crates/kuvo_services`; `gpui/kuvo`).

## Where new code goes

CLAUDE.md's first two rules, in full.

- **A box decides, a client draws.** Sessions, agents, accounts, models, settings, files, git,
  processes, the network and what's allowed belong in `box/`. A client reads the box's state,
  changes it through a route, and draws the result. Keep clients thin enough that a new client
  (Windows, Linux) is almost trivial; between two working designs, pick the one a new client would
  rewrite less of.
- **The box states facts** for clients to present, documented where each route is defined
  (`box/crates/kuvo_protocol/schema`) and, for the rules a route can't say, in `protocol/PROTOCOL.md`, so
  another client can use them.
- **Only this stays in a client:** drawing and layout, animation, window and selection state, the
  side panel's browser view, and what only an installed app can do (updating itself, login items,
  notifications). The keeper starts and watches the box and takes on no features.
- **Never add** a route only the app answers, a copy of
  box logic in a client, or client logic
  "for now", "until the box can", or because the app is quicker to change.
- **Logic already in a client:** don't extend it. Move it to the box if that's small; otherwise
  make the smallest fix and list it in your report as left to move.
- **If something truly can't be on the box,** say why before building it; the user decides.
  Plans and briefs name where each new piece of logic lives.
- **Never only for this Mac**: not only in the app, only for the Mac's box, or only through the
  Mac's SSH connection. Where a box can't do something yet, say so in the UI and your report;
  never quietly make the Mac a hub.
- **Every operating system in one place.** `IS_MAC` means the box beside the app, not the
  system. Prefer code that's the same everywhere; where systems differ (file watching, processes,
  paths, the keeper, the shell, Keychain versus files), handle each in one place, test each, and
  say plainly what can't apply on one and why.

## Remaining work

Box-authored removal choices, offline saves for a sole box, wider owner lookup,
box-authored update and compatibility display, the keeper's SSH launcher, and
current-model setup creation have landed. Letters still have their own peer locator.

- Retire the old update path, unconverted setup authority, split launch, folder layout
  steps, pending predecessor save formats and 0.7 import paths when supported readers
  and rollback permit it. Freeze the folder layout at 23: incompatible new data goes
  to a new path. Split launch has its own [step 7](one-client-process.md#remaining).
  Whether to retain unpaired SSH aliases remains a separate decision.
- The phone app is retired. APNs and legacy wire routes are still present. Decide
  separately when installed-client support can be removed.
- Reduce idle traffic by comparing the shared snapshot sequence before sending a full
  copy, and checking the lease at renewal or takeover time rather than every two seconds.
  Consolidate the leadership epoch and relay term when converting old setup models.
- Simplify cross-computer proof layers to stable operation IDs and owner deduplication
  where the trusted-computer rule permits it. Preserve the removal outcome rules:
  access ends at once, and a verified backup and prepared moves precede erasure.
  Revisit the generation fence by stopping writers before capturing the backup.
  Remove the all-member merge capability check once all supported releases can merge.

Sparkle updates the installed desktop client. Each Rust keeper updates its computer independently.

See [Kuvo on Windows](windows.md) for the WSL, native box and desktop plan.

### Update All

On the Rust box, `POST kuvo/update {"now":true}` requests a fresh local keeper feed
check. It cannot advance the signed release's switch time. The old offer and remote
retry routes no longer coordinate releases; the authenticated installer repair remains
for older installations. A computer that cannot reach its feed is still up to date while it
runs the newest version any of its computers has; once one has a newer version, it can't update
and says why its last check failed (the name lookup, the connection, the time or the feed's
answer, `feedProblem` in its update facts). So a computer that's alone, or a setup whose computers
all can't reach the feed, isn't told a newer version exists: none of them knows of one.

`GET kuvo/computers` and its events include `setupUpdate` with the setup's state,
version, away and behind computers, an optional setup-wide `reason`, and a
`behindReasons` map keyed by computer key. A connected older computer preparing after
another has switched is catching up, including when its release announcement was delayed.
The old per-computer update fields and fleet summary remain for older clients.

### Chrome Stable updates (Rust box)

The browser installer checks the Chrome for Testing [Stable availability list](https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json)
at startup and daily, with a shorter retry after failure. Every computer prepares the pinned
browser in the background shortly after startup. Archive transfers yield bandwidth in the
background; a browsing request joins the same installation, reports progress through MCP,
and removes the transfer cap. A failed background transfer backs off, or can be retried on
first use. The repository pin is the minimum and remains the initial-install and fallback
source.

Google's list publishes versions and URLs, not cryptographic release digests.
The installer requires the exact HTTPS Google Cloud Storage URL constructed
from the four-part Stable version and the computer's platform, with no redirects.
The storage object's [published checksums](https://cloud.google.com/storage/docs/xml-api/reference-headers#x-goog-hash)
must both be present and verified (CRC32C and MD5), along with its length, a bounded
archive, its expected top-level directory and executable, and in-tree links.
These storage checksums detect corruption, not publisher forgery: HTTPS
authenticates the source. Chrome for Testing on macOS is ad-hoc linker-signed,
with no Google developer identity signature and no bundle resource seal (see
[upstream CfT issue 227](https://github.com/GoogleChromeLabs/chrome-for-testing/issues/227)).
Strict, deep code-signature verification is run and logged for information, not
used as an installation gate: it fails on the unchanged official archive.
Extraction keeps the existing no-quarantine handling: no quarantine attributes
are removed and no system security checks are disabled. Pinned downloads retain
their repository SHA-256 checks.

The installer prepares the candidate in a separate version directory. The browser
manager retires the old process once its last browsing lease ends, then tries the
candidate on the next launch, preserving a copy of the existing profile. Chrome must answer DevTools with the exact advertised version
and initialize normally before the current build is published. A failed start
restores the profile, keeps the previous build selected and retries that build.
A crash during trial leaves the profile backup for recovery. Once the switch
succeeds, older unused builds are pruned; the previous build remains. The
browser status includes the selected version and the last completed check time.
