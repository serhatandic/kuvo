# How Kuvo works

How the boxes work today (main computer, updates, ownership, agents, how clients connect), and where new code goes.

Every computer runs the same **box**: the coding agents (OpenCode among them), their conversations, bots and
wake-ups. Each box works on its own, with no client connected. One of them is the **main
computer**, which alone decides what the whole setup shares. **Clients** (the desktop app, the menu
bar) show what a box says and ask it to change things. Computers reach each other through
**Kuvo's relay**, end to end encrypted, so the relay can't read what they send.

Rows marked **Older** name a mechanism kept beside the current one so released versions keep working.

| Concern | The one mechanism | Where |
|---|---|---|
| Who's the main computer | A 60-second lease at Kuvo's relay. The main renews it every 40 s, on its open connection while nothing but the time changes, and tells the others, which ask the relay themselves only when that word stops. When it lapses, another computer claims it: always-on computers at once, the rest a minute later. The new main signs a certificate for the next epoch, and the rest follow. A main without a fresh lease pauses setup-wide changes and says so, unless it's alone in its setup, where nothing could take over. A new setup starts in this model, epoch 1's certificate and checkpoint signed as it's made. **Older:** setups that haven't converted keep the old model's branches. | `relay/src/leases.ts`; `box/crates/kuvo_setup` |
| Shared data | The main saves setup-wide values alone: membership, devices, settings, personalities, labels and the user's custom subagents. It publishes them as one signed copy. Members keep that copy, so whoever takes over starts from it. | `box/crates/kuvo_setup`; `box/crates/kuvo_store/src/declarations.rs` |
| Updates | The Rust keeper checks the installed release channel every five minutes, prepares signed releases beside the running version, and independently switches at the signed release time or when ready thereafter. The resident reports status, prompts a feed check when a peer announces a newer release and keeps authenticated legacy installer repair. Mixed versions work; an away computer catches up when it returns. No peer update packs or main barrier. See [Updates that cannot get stuck](updates-unstoppable.md). The same keeper updates the app, and itself, on the Mac too; a Mac app whose keeper doesn't yet still has Sparkle. | `box/crates/kuvo_keeper`, `box/crates/kuvo-box/src/updates.rs` |
| Where logic lives | The box decides, and clients draw. One set of routes serves every client, and a feature list says what each box has. | `box/crates/kuvo_server`, `box/crates/kuvo_protocol`; `protocol/PROTOCOL.md` |
| Who owns a conversation, bot or group, and how others find it | The computer it lives on. A move hands it from one computer to another, and only those two take part. "Where does this live?" is one rule, in `ownerOf`: here, if this computer has it (its session list, bots and group chats); else where this computer's move journal sent it; else the one computer that says it has it. Each computer announces every record it has (`owns`, digests of the IDs). A request that reaches the wrong computer goes on to the owner, or the client is told where the record is. **Older:** letters and the agents list still find a peer's conversation their own way (`peerOf`, with `moved` notices). | `box/crates/kuvo_peers`, `box/crates/kuvo_move` |
| Running agents | OpenCode runs provider-model sessions through its own installed program, started on demand ([OpenCode as one more coding agent](opencode-agent.md)). The resident's agent adapters run Claude Code, Codex, Grok Build and Antigravity. Each agent's process runs under a **holder** of its own. A resident on its way out (an update, a release switch) lets go of every holder, at work or between turns, and never stops one; only the new resident attaches, and takes each up where it is. Kuvo's tools and each of the computer's own MCP servers are a program the agent starts (`kuvo-box mcp`), which reaches the tools relay by a socket only this account can open or take the place of (a named pipe on Windows), so a key and a call never reach anyone else, also while Kuvo restarts. After a restart that program connects again by itself: what nobody heard is said then, and a call to the person's server that may have been heard isn't made twice. The relay keeps its keys, so a held agent's tools keep working. It opens no port: only the one agents of beta 104 or before were told of stays until the last of them ends, for their keys alone, which are worth nothing once somebody else had it; what it asks of Kuvo's own tools waits until the new resident has started, so its list is never read before the resident knows its routes, bots and integrations (connecting and listing tools wait up to 10 minutes for a slow start, a call 45 seconds at a time). The box keeps each session's queue. | `box/crates/kuvo_agents`, `box/crates/kuvo_engine` |
| How clients reach Kuvo | One process per computer (`kuvo-box serve --resident`) answers three ways: the local app over loopback HTTP (password in `run/serve.json`), SSH (`bin/kuvo-start route-to`, which runs `box route-to` on the native box and passes it to that process over a private socket), and the relay (Noise sessions). The app uses only local HTTP and the paired relay; the SSH route remains for older clients. All three go through one dispatcher. **Older:** the split launch (`run` plus `serve --kept`) and the plain `box route` over SSH, with an engine-picking fallback only for installations without the keeper launcher. | `box/crates/kuvo_server`, `box/crates/kuvo-box/src/serve.rs`; `gpui/kuvo_box/src/transport.rs`, `local.rs`, `ssh.rs` |
| Getting between computers | Peer mail: messages encrypted with Noise between computers' keys, which the relay passes on without reading. A computer is added by approving a setup code request. A computer that's alone, with no older paired device, isn't connected to the relay at all: `RelayHandle::stay` lists what it connects for. Big things go as mail in parts: moves. | `relay/src/relay.ts`; `box/crates/kuvo_peers`, `box/crates/kuvo_setup` |
| Keeping Kuvo running | The Rust keeper on every computer starts and watches the resident box. The resident schedules wake-ups and starts OpenCode on demand. Browser clients and tools start the browser when needed. On Linux an `@reboot` line starts it. A Mac added over SSH by an earlier beta can have that line too; macOS runs what cron starts on the efficiency cores only, so there the keeper has launchd start it again (`ask_launchd` in `kuvo-start`). An agent’s shell runs at low priority, and so would a keeper started from one: root raises it again, on Linux the updater starts it instead (`run/keeper.asked`; after an agent’s own `pause` it stays ten minutes for that; one at low priority itself isn’t asked, and leaves the updates to cron’s as that comes round), and on a Mac launchd does. On a Mac, Kuvo Helper starts it: a signed launch agent, which also holds Keychain access. | `box/crates/kuvo_keeper`, `box/crates/kuvo_setup`; `mac/helper/Sources/KuvoHelperKit/BoxHelper.swift` |
| Stored data and formats | Everything is in `~/.kuvo-code`. Each kind of data is declared once, with its owner, backup and restore. Each file carries a format version. A change older builds can't read goes to a new path, so going back a version always works. **Older:** a folder layout number (frozen at 23) still sits beside this: incompatible new data goes to a new path, never a new layout step. | `box/crates/kuvo_store` |
| Removing a computer | **Unlink + wipe** is one accepted removal: access ends at once, and the computer erases only after its planned moves are verified. Daily backups are retired: a removal that already relied on one still checks it first. | `box/crates/kuvo_setup` |
| Secrets | The vault. A Mac keeps values in the Keychain, through Kuvo Helper. Other computers keep them in encrypted files, whose key is in DPAPI on Windows and in a file only the box's account can read on Linux and a Mac without the Helper ([vault-08.md](vault-08.md)). Coding agents keep their own sign-ins where they always do. | `box/crates/kuvo_services/src/vault`; `mac/helper/Sources/KuvoHelperKit/HostKeychain.swift` |
| The browser | Each box runs its own Chrome for Testing, kept by `kuvo-browser.js host`. Agents browse with its tools, and clients watch and use it live in the side panel. An idle tool connection lets Chrome close, and the next browser operation reopens it. | `box/resources/browser`, `box/crates/kuvo_services/src/browser`; `gpui/kuvo_box/src/browser_view.rs` |

Custom subagents live in the main computer's signed shared library. A computer imports its
old OpenCode definitions once, using its running agent only if one is already available;
otherwise it reads the saved configuration. Late imports add missing names, not ones the
user has removed, and another one of a name the library has under the next free name (`reviewer-2`). A computer
that joins with a code offers its own the same way, once it's in the setup. The accepted copy on every computer supplies the native definitions
for each coding agent. OpenCode receives the same library through its launch configuration,
not as the authority for the library.

The instructions for every session come along with a code too: the main puts the paragraphs its text
doesn't have below it, once per computer. Nothing is cut: past the 20,000 characters a person may write
it's kept whole, and the settings page asks for less at the next change.

## Features on top

- **Undo:** each coding-agent message keeps its project files for seven days on the computer
  it runs on. The same computer stages the conversation cutoff and restores the files; see
  [a week's Undo history](undo-snapshots.md).
- **Bots:** a bot lives on one computer, its home, and moves the way a conversation does (`box/crates/kuvo_work/src/bots`). Its memory, `MEMORY.md` and `memory/` in its folder, is the same whichever agent runs it: the box gives it to every agent (see [A bot's memory](bot-memory.md)).
- **Wake-ups:** each box fires its own sessions' and bots' wake-ups, with no client connected (`box/crates/kuvo_work/src/wakes`). They're one SQLite database, `wakes/wakes.db` (`kuvo_store::wakes`), which only the running box changes: an agent's tools and `kuvo-wake` ask it.
- **Work Queue:** each item belongs to its queue's owner and is kept by the main; every other computer keeps a read copy and makes its writes on the main, holding them while it's away (`box/crates/kuvo_work/src/queue/`). Numbers come from the main's ledger, and the relay lease keeps the highest one given out. All of it is one SQLite database, `run/work-queue/queue.db` (`kuvo_store::work_queue`; its tables: [stored formats](stored-formats.md#the-work-queues-database)); attachments are files beside it. The running Kuvo is its only writer and keeps it in memory for every reader (`queue/saved.rs`), so nothing looks at the disk for a list. One change, with its history, links, receipt and count, is one transaction (`store.change`): saved whole or not at all, then shown to readers. Who changes the queue takes its turn (`QueueLock`) from the items it's planned from to the change saved. A turn stays on the thread that took it (it isn't `Send`), so it's never held while waiting for another thread, the setup or a lock: what a change needs from those, like the numbers' lease, comes first. A hold of a second or more is logged.
- **Kuvo Account:** one account for a setup, held by its main computer, for rented sandboxes and the work licence. The desktop draws the account routes and the Computers list; no bearer reaches it. The flow uses a stand-in until the payment and provisioning integration is enabled. See [Account and rented computers](account-plans.md).
- **Skills:** Kuvo's own skills are shared with every computer and delivered to its coding agents. See [Skills](skills.md).
- **Coding-agent accounts:** an account is one agent pointed at one folder on one box. The first is the agent's own sign-in, and the agent renews it and reports its usage itself (`agent-accounts.md`; `box/crates/kuvo_agents`).
- **Usage:** each box reads its own accounts and tells its peers, so every box lists them all. The menu bar shows the limits (`box/crates/kuvo_services/src/usage`; `mac/helper/.../MenuBarItem.swift`).
- **Insights:** each box keeps a SQLite index and swaps pages of usage metadata with its peers (`box/crates/kuvo_services/src/usage`). It keeps a year of usage and 40 days of the coding agents' own calls; older records fold into quarter-hour rollups that views read as they read records, and the folded keys are kept so none is taken in again. Rollups are made only once the release is confirmed, in tables an older box never reads, so a rollback loses nothing. The index moves once to `insights-2.sqlite` at a quiet time after the release is confirmed (`insight_rollup.rs`, `insight_slim.rs`, `insight_keep.rs`).
- **Library:** each box keeps what was handed to you there and mails the metadata to its peers. The nearest box filters and combines its kept copies (`box/crates/kuvo_services/src/library`, `box/crates/kuvo_peers`).
- **Delivery:** the desktop shows sends immediately and hands each to its box once; the box keeps and retries it, and says where it is (`deliveryLine`). The desktop offers the same ID again only after its box never answered, once that box is heard from. The box settles interrupted sends and the resident keeps queued messages across restarts. The shared event line carries merged session, waiting and queue lists for clients that subscribe to them. See [Message delivery](message-delivery.md).
- **Help for agents:** the Rust box embeds the release's app-label map generated from desktop
  and box drawing declarations, and the pinned website guide. Every native Kuvo MCP server
  offers `kuvo_help`; it searches these offline and returns allowlisted local setup facts.
  It doesn't open a view or make changes. See [the help corpus](../../box/help/README.md).
- **Settings for agents:** `settings_read` and `settings_change` go through the same page and the
  same change as a click (`box/crates/kuvo_services/src/settings/by_agents.rs`). Each row and
  action is marked beside its page (`MARKS`): an agent does it, it asks the person on a card, or
  it's never an agent's. A skill's or an MCP server's row names the tool that does it instead
  (`Mark::Elsewhere`): `skill_add`, `skill_change`, `service_add` and `service_change`, which do what
  Marketplace's buttons do (`skills.md`, `marketplace-sign-in.md`). One without a mark asks. The box judges the mark in every permission mode,
  and no setting changes one. A new row that an agent may change by itself is the user's to decide.
  What's done at once leaves a line with Undo in the chat, kept as a proposal already answered.
  - *Another computer's* go through one peer call (`Tool::Settings`, `settings.by-agents`): that
    computer reads its own pages, judges its own marks and makes the change, and the one with the
    chat has the line or the card (`settings/from_others.rs`). The card keeps the page's revision, so
    a yes to what has changed there since does nothing and shows it as it is now. Nothing is kept for
    a computer that's away. Permissions, and whether a computer takes work, are never changed from another.
  - *The app's own* (page `app`) are kept by the app on its device, so its box asks it: the open app
    says them and makes what's wished of it (`settings/app.rs`, `gpui/kuvo/src/yours/agents.rs`). A row
    the box doesn't list in `ROWS` isn't told to agents. Without a name, it's the app where the person
    is; at two computers the agent gets both names and asks.
- **Computers for agents:** `computers_read` says how each computer stands from the Computers page's own
  row (`kuvo/computers`), so it asks the others nothing; `move_session` moves a conversation to another
  one, always on a card the person answers, in every permission mode
  (`box/crates/kuvo_work/src/work/agent_tools/computers.rs`). One on another computer is moved by its
  own, through one peer call (`Tool::Computers`, `computers.by-agents`). No agent wakes, stops, adds or
  removes a computer.
- **Usage, stops and reports for agents:** `plan_limits` with `days`, `account` or `session` puts the
  Insights page's own summary (`kuvo/insights/summary`) in words, so an agent never counts anything
  itself (`agent_tools/usage.rs`). `read_conversation` with `stopped` says how the last turn ended
  from what the conversation, its queue and this process know (`kuvo_engine/src/how_it_ended.rs`); what
  isn't recorded is said as that. Both name only what the asker can already read. `report_problem` writes
  a report that goes where Send Feedback goes, always on a card (`agent_tools/reports.rs`). Log lines
  leave a computer only through `kuvo_engine/src/logs.rs`, which takes secrets out.
- **Side panel:** files, terminals, Changes and the browser. Each is a box route that the app draws (`box/crates/kuvo_services`; `gpui/kuvo`).

## Where new code goes

CLAUDE.md's first two rules, in full.

- **A box decides, a client draws.** Sessions, agents, accounts, models, settings, files, git, processes, the network and what's allowed belong in `box/`. A client reads the box's state, changes it through a route, and draws the result. Between two working designs, pick the one a new client would rewrite less of.
- **The box states facts** for clients to present, documented where each route is defined (`box/crates/kuvo_protocol/schema`) and, for rules a route can't say, in `protocol/PROTOCOL.md`.
- **Only this stays in a client:** drawing and layout, animation, window and selection state, the side panel's browser view, and what only an installed app can do (updating itself, login items, notifications). The keeper takes on no features.
- **Never add** a route only the app answers, or client logic "for now" or "until the box can". Logic already in a client: don't extend it; move it if that's small, otherwise make the smallest fix and list it in your report. If something truly can't be on the box, say why before building it; the user decides.
- **Never only for this Mac.** Where a box can't do something yet, say so in the UI and your report; never quietly make the Mac a hub.
- **Every operating system in one place.** `IS_MAC` means the box beside the app, not the system. Where systems differ (file watching, processes, paths, the keeper, the shell, Keychain versus files), handle each in one place, test each, and say what can't apply on one and why.

See [the app on Windows](windows-app.md) and [on Linux](linux-app.md).

## Update All

`POST kuvo/update {"now":true}` requests a fresh local keeper feed check; it cannot advance the signed release's switch time. The old offer and retry routes no longer coordinate releases, and authenticated installer repair stays for older installations. A computer that can't reach its feed is up to date while it runs the newest version any of its computers has; once one has a newer version, it says why its last check failed (`feedProblem`). A setup whose computers all can't reach the feed isn't told a newer version exists.

`GET kuvo/computers` and its events carry `setupUpdate` (state, version, away and behind computers, `reason`, `behindReasons` by computer key, and `title` and `words`, where it stands as a client draws it). Each row says how its computer stands (`status`, `line`, `compatibilityNotice`) and whether it can be made the main computer now (`makeMain`). The old per-computer update fields and fleet summary remain for older clients.

## Chrome Stable updates

The browser installer checks the Chrome for Testing [Stable list](https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json) at startup and daily, and every computer prepares the pinned browser in the background. The repository pin is the minimum and the first-install and fallback source.

- The list gives no digests, so the installer takes only the exact HTTPS Google Cloud Storage URL built from the version and platform (no redirects) and requires its published CRC32C and MD5, length, a bounded archive and the expected layout. These detect corruption, not forgery: HTTPS authenticates the source.
- Chrome for Testing on macOS is ad-hoc signed ([upstream issue 227](https://github.com/GoogleChromeLabs/chrome-for-testing/issues/227)), so strict signature verification is logged, never a gate. No quarantine attribute is removed and no system security check is disabled.
- A candidate is prepared in its own version directory and tried on the next launch after the last browsing lease ends, with a copy of the profile. It is published only once Chrome answers DevTools with the exact advertised version. A failed start restores the profile and keeps the previous build, which always stays.
