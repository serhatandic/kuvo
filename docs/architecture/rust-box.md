# The box in Rust

The box's shape and contract: its processes, how it runs each coding agent, what it keeps for released versions, and the rules that keep it idle when there is no work.
Build and test commands are in [the box README](../../box/README.md); the crates are `box/crates/*`.

The box (`box/`) is one program for macOS, Linux and Windows (native and WSL2). It speaks the
protocol of released versions, reads every layout a release left, and does the move from older
releases itself. It shares types, rules and test vectors with the desktop.

## 1. Shape

- `box/` is its own Cargo workspace with its own `Cargo.lock`, not a member of the `gpui` workspace
  (joining it would make every box build compile GPUI). Two sans-IO crates, `kuvo_protocol` and
  `kuvo_wire`, are shared with `gpui/kuvo_box` by path; a change to them also runs `kuvo_box`'s tests.
  Builds: `scripts/cargo-box.sh` ([build lanes](../../CONTRIBUTING.md#tests)).
- `unsafe_op_in_unsafe_fn` and `undocumented_unsafe_blocks` are denied. The release profile is sized for
  the binary budget; unwinding stays on because supervision needs it.
- `eprintln!` and `println!` are `kuvo_log`'s in every crate that prints, and in the desktop app (`#[macro_use] extern crate kuvo_log;`
  in its root; a test fails where it's missing). The standard ones panic where the line can't be written, and
  the logs lie on the same disk as all Kuvo keeps: on a full one, saying that something couldn't be saved
  ended the task that said it. A command whose answer can't be written ends with a failure.
- Crates are one per area so parallel sessions edit different ones. `kuvo_move` (the move from
  released versions, section 4) is its own crate so it can go whole. `kuvo_engine` holds sessions,
  queues, receipts, asks, delivery and search, plus OpenCode's `api/…` passthrough kept only for
  released 0.7.x Macs.
- Git stays the `git` command. Terminals are the box's own (`kuvo_os::pty`: `openpty` on Unix, ConPTY on
  Windows) at the `api/pty` paths; nothing runs for them until one is opened. SQLite, fsync and Git run
  on the blocking pool so the request loop never waits.

**Processes.** One binary, `kuvo-box`:

- `serve`: the resident, one per computer: link, server, setup, peers, the agents bridge (`kuvo/agents/…`
  is answered in-process; no separate bridge process), services, wake-ups, and OpenCode and browser
  supervision.
- `hold`: one per agent process, speaking `hold/1`; holders keep agents alive across a resident restart.
  A welcome with `notedInput: true` lets the controller send a turn's `meta` in the same frame
  as its input `i`, including the RPC request number. The holder owns both once it reads the
  complete frame. Older holders still get separate frames. On adoption the welcome's notes
  include any input received since the resident read the holder's record.
  Codex and ACP reserve a mailbox per saved conversation before reading the socket. Answers
  follow the saved request IDs and child events follow their parent. An exit waits behind
  the events already in each mailbox. Ordinary output has 32 MiB per restoring conversation.
  The limit includes completed tools. Overflow leaves one gap notice, preserving
  questions, answers and ends. An ACP child whose parent is unclear waits for an
  explicit link until the saved conversations attach. Unclaimed requests are declined.
  If a conversation's files stay unreadable, the resident retries at increasing
  intervals for three minutes before releasing its mailbox and reporting the failure.
  When only the socket drops, Codex's, Grok Build's and Antigravity's connection takes the same holder up again
  for up to five seconds (`kuvo_agents/src/rpc/link.rs`), under the generation it already has, so it never
  displaces a newer controller. `hold/1` has no receipt for a line: with a request left that no answer or
  later note shows arrived, it ends as lost instead. An answer to the agent's own request then goes only
  once the holder lists that very line as still open, since the agent may have given its number to another
  request meanwhile. An adapter answers the very request it was told of (`Rpc::answer`, by its line),
  so an answer whose request another took the number of since never goes; every answer also names
  that line's SHA-256 (`answers` beside `i`): a holder with another request open under the number
  refuses it, one without the field goes as before, and older
  holders ignore it. Claude Code's connection goes through the same link: after each message it writes a
  note (`claudeSaid`, a fresh value) as proof the message arrived, and since its holder keeps none of
  Claude Code's requests, the conversation sends `initialize` again and shows from
  `pending_permission_requests` only the asks it hasn't shown, by ID (mid-turn that's all it does:
  the turn under way and what ended meanwhile are left as they are).
- `keep`: the keeper. `route`, `route-to`: the SSH entries. `mcp`: the stdio MCP forwarder agents start.
  Installation and removal also run in this binary.

Separate: OpenCode (unmodified, on demand), Chrome, the agents' CLIs, Kuvo Helper on a Mac,
the relay service (`relay/`).

**Budget:** resident at most 40 MiB PSS idle, a holder 3 MiB, the whole box without OpenCode 50 MiB, the
binary 20 MB stripped.

**Windows rules found by probing:**

- A named pipe has a protected DACL with one ACE for the account SID and `PIPE_REJECT_REMOTE_CLIENTS`.
- A Job Object has one owner handle with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
- Replace a file with `FileRenameInfoEx` (replace and POSIX flags): it works while a reader holds
  `FILE_SHARE_DELETE`. `MoveFileExW` with replace and write-through fails with access denied.
- Chrome cancels a download when the folder mixes forward and back slashes: pass the native path as
  built from path parts.
- Credential Manager is not reachable from an SSH sign-in, so Linux and Windows keep secrets in
  wrapped-key files; a Mac keeps them in the Keychain through Kuvo Helper.

## 2. How the box runs agents

| Agent | How the box drives it |
|---|---|
| Codex | `codex app-server`, JSON-RPC on stdio. |
| Antigravity | ACP on stdio (several sessions per process under one holder), `agy acp` only. |
| Claude Code | The user's Claude CLI over stream-json and its control protocol, directly (no SDK sidecar). |
| Grok Build | The pinned `@cursor/sdk` in a small pinned Bun sidecar under a holder, installed on first use (the headless CLI's stream lacks what Kuvo consumes). The only SDK sidecar. |
| OpenCode | Its own server (`opencode serve`), one process per computer, started only when needed ([design](opencode-agent.md)). Opening the app starts none. |

Codex asks before most steps, but not before one a rules file of its own allows (`~/.codex/rules`, a
project's `.codex/rules`), nor before one that only looks. Where the person said something is never
allowed or always asked about, a `PreToolUse` hook has Codex 0.173.0 or newer call `weigh_step` before
each step (`codex/weigh.rs`): a tool of Kuvo's server that's in no list, answered by what the person
said alone (`AskSink::by_what_you_said`). What nothing holds back is answered beside the conversation's
own loop, which may be busy saving rows (`Answering`); the rest goes through it. A step that gets no answer is refused (`onFailure`); the
forwarder waits through an update. The hook is in the launch settings, so nothing is written to a Codex
folder. Codex runs it only in a thread that's told its hash, so a conversation without such a rule asks
nothing. A first rule counts from an open conversation's next turn, later ones from the next step.

A permission ask answered Always goes to the agent as allow-once: remembering Always is Kuvo's job,
never the agent's.

**Claude Code.** Reply to control requests with the request ID; keep tool-use IDs distinct from callback
IDs. Keep the SDK's callback cancellation and permission deduplication: a repeated `initialize` on an
open ask returns the same request in `response.pending_permission_requests` and is answered once;
reinitializing with an unanswered hook sends `control_cancel_request` for the old callback. SDK field
mappings (`permission_suggestions` to `suggestions`) belong at this boundary. The preset is the CLI's
default prompt plus `appendSystemPrompt` in `initialize`; `--plugin-dir-no-mcp` loads a plugin without
its MCP server; `--settings` carries the memory directory and skill and sandbox overrides. Model, effort
(`effortLevel`; null clears) and permission mode change on the live process; omitting `model` returns to
the account's resolved default. Kuvo uses no in-process SDK MCP servers. Match the SDK's
`CLAUDE_CODE_SDK_READS_SESSION_STATE=1` and handle process exit and stderr alongside result frames. A
turn result can acknowledge several user UUIDs; `/clear` emits `conversation_reset`. Keep the SDK
reference's frame and reply fields for local-command output, notices, hook and plugin failures, refusals,
memory recall and session-scoped permission updates.

Claude Code decides when it continues after a background task. Its public SDK types (0.3.303) have no
frame that says a task's continuation is queued or about to start, and no request that cancels one:
`task_notification` says only that the task ended, a result's `queued_turn_count` leaves such entries
out, and `interrupt` with `cancel_queued` drops them all without naming them, so never use it for this.
A named native turn withdraws Kuvo's own notice of that task only while the notice still waits alone in
the line. Once it's selected or merged, both turns stay: a result told twice is better than one lost.
`cancel_async_message` can withdraw a prompt Kuvo sent, by its UUID, until Claude Code takes it. It needs
the native turn's exact task first, and must never be used on a prompt that carries anything else. A
result's `origin.runId` may name the task's run, but only as that turn ends, and the types don't say
which results carry it: check it on real output before relying on it.

**Grok Build's sidecar.** One JSON object per line. Requests `{id, method, params}`: `create {options, resume?}`
returns `{agentId}` (null for a missing resume; store options carry `local.store.root`); `send {agent,
run, message, options}`, `cancel {run}` and `close {agent}` return `{}`. Notifications: `delta {run,
update}` and `ended {run, result|error}`; subscribe by run ID before sending or replaying holder lines.
Errors are `{id, error: {code, message, data}}` and keep the SDK's name, code and status for sign-in and
limit handling. The sidecar also serves browser login and cancellation, credential-store access, account
lookup and the model catalog; keep account state and held-worker state separate.

## 3. The contract the box meets

- **Route shapes:** `kuvo_protocol` owns the schema, native additions and feature list;
  `scripts/route-shapes.sh` exports `answers.json`, `features.json` and the route reference; the build
  generates types and the checker, held to `box/test/fixtures/routes/shapes/cases.json`. The update gate
  is `protocol/gate-required.txt`. `FEATURES` only grow. `kuvo/info`'s `bridge` and `pieces` name the
  resident's own version.
- **Conformance:** `protocol/conformance/` launches a box's `serve` in a scratch home and drives it over
  authenticated loopback HTTP and the line. Run one area with
  `KUVO_BOX_BIN=box/target/debug/kuvo-box KUVO_CONFORMANCE_AREA=bots node --test protocol/conformance/routes.test.mjs`
  (areas are the route fixture stems plus `resident` and `two-boxes`). The
  [differential runner](../../protocol/conformance/differential/compare.mjs) compares two boxes from one
  home snapshot; seed an existing identity so keys and signed documents compare
  ([testing](../testing.md#box-conformance)).
- **Kept byte for byte:** what 0.5–0.7.2 and 0.8.0-beta.1 Macs send and read; `hold/1` transcripts;
  canonical-JSON digests of signed documents; the keeper's records
  (`serve.json`, `link.pid`, demand markers); the relay, link and Noise vectors. Golden homes (a
  0.5–0.7.2 Mac and its machine, a beta.1 Mac and machine, a layout-23 home with every stored family)
  must open and end at the layout the box writes ([fixtures](../../protocol/conformance/compat/README.md)).
- **Stored formats:** the layout is frozen at 23; later changes are new paths or per-file versions.
  Older homes are read through the move (section 4); a folder stopped mid-move resumes. Every per-file
  version check in [stored formats](stored-formats.md) stays.

**Rules that must hold:**

- Suggested folders and file ordering sort as ICU root collation (numeric, case-blind, whatever the
  computer language); a `?` in a typed address or folder name is never cut as a query.
- A Settings row id built from a raw path trips the route path guard (403 on Remove): use a reversible
  URL-safe opaque id, never weaken the guard.
- `run/link.seen` is an empty marker touched at most every five minutes on authenticated non-app traffic;
  released Mac apps read its time to decide whether to leave the engine running on quit.
- `run/link.version` is the resident's build as plain UTF-8, no newline; the keeper's readiness check and
  the legacy setup command compare it with the running build.
- Peer reach files (`run/peer-reach.json`, `run/peer-reach-checked.json`) keep another peer's saved
  numeric observations, fractional timestamps included, when a write touches one peer.
- Group chats keep `seats`, `seatBoxes` and `agentSeats` for earlier releases; a bot on a computer
  without `groups.own` sits out with "needs an update", and turns from an older owner are still answered
  in the bot's own conversation. Bots keep the `offlineEdits` and `offlineJob` an older box wrote.
- A paired device's removal or handover reaches the main as a setup message naming the device as
  submitter; the main checks the device again before committing. A repeated removal changes nothing; a
  handover names its epoch.
- A paired device's change to a record another computer keeps is decided once by that keeper per
  operation id and the decision is stored, so a retry gets the same answer even after the device lost
  access (`data.scoped-forward`).
- After a takeover the new main numbers Work Queue items strictly above the old main's relay high mark:
  numbers are never reused.
- Work Queue lists read the local copy. The main accepts writes, with operation IDs for
  retries. On a change of main, preserve the relay high mark and the saved copy's setup.
  [Queue storage](stored-formats.md#the-work-queues-database) and [mail](relay-traffic.md#work-queue-edits-and-recovery)
  cover offline edits and recovery.
- A move needs both computers online: asked while one is offline, the box refuses at once, so nothing
  waits half begun. The source keeps the retired original until its backup is saved; if a switched
  source cannot export it, it keeps the original, reports cleanup pending (the location already points
  at the destination) and retries on an interval. A destination that cannot delete a dropped copy keeps
  it held and replays the same drop proof on a late switch.
- Chrome is driven over a child pipe only (inherited handles on Windows), never a network debugging
  port. Listing browser tools leaves Chrome idle. A tool or viewer can start it on demand.

## 4. Released versions and the move

- **Release and keeper.** Keep `box.json` beside `bin/` in the signed Rust pack.
  The manifest must name the release version and set `launch: "rust"`.
  The [keeper](updates-unstoppable.md) selects the release and decides a trial. A resident
  restart must adopt existing holders. Keep [older launch and rollback paths](one-client-process.md#launch-and-rollback)
  readable while supported releases use them.
- **Move from 0.5–0.7.2 and 0.8.0-beta.1.** `kuvo-install`, or the first start, finds older data (a Mac's
  app folder, a machine without a bridge, a beta.1 home) and moves it into `~/.kuvo-code` at the frozen
  layout, automatically and resumable. `kuvo_move` carries the items PROTOCOL.md "For released Macs"
  lists, checked against `protocol/compat-kinds.txt`:
  - `stays` items are served behaviour, since a box can be visited by a Mac that hasn't updated. `files`
    is the hard one: a 0.7 Mac still copies its own engine, bridge and keeper over the machine's, and the
    keeper must notice and repair from its release.
  - `next` items count as ported; the rest are steps of the move. Of the 23 layout steps only step 1's
    work (the staged import) runs, inside the move.
  - **Its machines come along.** The moved Mac is the main of a new setup; its machines (`machines.json`,
    with the keys its phone link knew in `phone-link.json`) join in the signed released-machine update
    over SSH. The machine's installer holds before its keeper starts and says who it is; the Mac adds it
    to its roster and sends back the signed roster it adopts, then the keeper starts. Authorization is the
    trust the machine already had in that Mac (the identity saved there, the phone-link key, and from
    beta.1 its own trust in the Mac's key). A machine trusting another Mac, or already in a setup, is
    updated and stays as it is; its conversations and work stay either way. The update waits quietly
    while the Mac can't write its setup and while the machine is off.
- **Approvals.** Auto is unavailable. Saved Auto falls back to Ask First. Keep the old
  reason codes for readers (`kuvo_work/src/approval.rs`). Recheck the current computer's
  permissions when deciding an ask (`kuvo_store/src/session_rules.rs`).
- The bridge runs in the resident. Keep both SSH verbs and the `serve.json` and
  `link.pid` records for older installations.

## 5. Idle work

Keep the resident, keeper and any agent holders separate from on-demand workers. A session,
a due wake-up or explicit provider discovery or sign-in can start OpenCode. Reading a list
must neither start it nor keep it running. See [OpenCode](opencode-agent.md). Chrome starts
for a browser tool or view. An idle MCP connection alone mustn't keep it open.

The resident does nothing until there is useful work. This changes when work happens, never which
computer owns it or the route shapes.

**Rule:** no permanent interval without actual work. A wake-up is an event (file or store change,
channel, relay mail, native process exit) or a real deadline (retry, expiry, next due date) that exists
only while its work does. Count a completed branch, not a registered deadline: the debug-only counter is
`kuvo_os::timer_fires` and `scripts/measure-idle-box.mjs` measures a resident (and keeper) in a private
fixture. For a Mac sample, use a debug executable with timer reporting. In a clean shell
without inherited agent or Kuvo variables, run this from the root.

    KUVO_BOX_BIN="$PWD/box/target/debug/kuvo-box" scripts/heavy.sh observe node scripts/measure-idle-box.mjs

The script reports Mac RSS and timer activity. Measure proportional memory separately on
a small Linux computer. The idle budget there is 300 MiB peak summed PSS and 5% of one
core over five minutes on two CPUs, 2 GB RAM, no swap and an empty home. Count short-lived
upkeep and sampler CPU. Leave the sampler out of memory totals.

- **Idle conversations:** one deadline, 15 minutes after the last work; if commands or subagents still
  run, check again in 15 minutes, else release every agent thread (the next message resumes the saved
  conversation). Shared agent processes stop five seconds after their last user. Active held turns are
  not idle.
- **Accounts and model lists:** discovery starts no agent process. Codex reads sign-in metadata and its
  last catalog (or its own model cache; an incomplete catalog never makes an unlisted model look gone)
  and refreshes when its app-server starts for work or a sign-in completes; with nothing cached, the first
  ask for a signed-in account starts it once. Passive reads of Claude's default account use sign-in
  metadata and a saved catalog. The account list can also ask for a [sign-in end](agent-accounts.md#when-a-sign-in-can-end)
  once per Claude login file and program version. Opening a picker requests a refresh. For signed-in accounts with
  no list or one over an hour old, Claude Code lists models in the background. Until it answers,
  the picker keeps the last list or shows provisional aliases with their state. After Claude Code
  updates, the next picker refresh or turn asks again. Catalogs are kept per account under `run/agents`.
- **Program checks:** none at startup. Agents settings checks on first use or refresh, otherwise daily; a
  local executable's path, modification time and length identify the last version read, so an unchanged
  executable is never run again.
- **Inventory and Settings:** no periodic refresh; a missed file notification or event-feed reconnect
  triggers recovery. Followed pages listen to their own files and events.
- **Library, Outputs, Marketplace:** content hashes and per-recipient ledgers mean an unchanged Library
  is not sent with a changed output. Peers advertising `data.library-change-copy` don't age out unchanged
  content; a released peer without it still gets the old 60-second refresh while connected, and no such
  timer runs with none. Marketplace projects on installation, setup, vault or settings changes. The
  artifact store opens at first real use, not at startup.
- **Keeper and updates:** the keeper follows selection and stop files and an exact-process exit
  notification (kqueue, pidfd, process handle); only a kernel without it polls. Trial and restart-backoff
  deadlines stay. Update rounds follow setup, peers and files and sleep when nothing is to prepare; fleet
  rounds follow release facts, not each transfer chunk; a failed direct download picks the next holder from
  the current peer view. Saved Codex terminal output keeps its last applied holder line per item, so a
  replay after a fast switch never appends twice.
- **Wake-ups, approvals, letters, peers:** wake-ups sleep until the next due time and hear of
  each change to them; the bots' folder is watched for one that brings its own. Approvals use live
  channels and file watches. Letters follow the outbox, replies and peer changes. The relay's departure
  push (`0x07`) marks a computer away instead of waiting for a rejected send.
- **Setup lease and Work Queue numbers:** a one-computer setup neither reads nor renews a relay lease. A
  live installer invitation starts it, and enrollment is fenced until the relay high-water mark covers the
  local number ledger. Solo numbering uses a durable local ceiling, carrying the last relay floor forward
  after the final peer is removed; that removal first confirms the roster at the relay, and a missing
  confirmation keeps the fence. With members the main renews twenty seconds before expiry; change mail
  prompts a read, and a missed hint or older main is recovered at expiry.
- **Work Queue exchange, remote work, moves, delivery:** recover once at startup, then wake on a
  saved change, route and relay changes, with retry and expiry deadlines only while such work exists. An
  unchanged acknowledged snapshot is never retold. Remote work reads no OpenCode with no peers and keeps
  the last good rows if it is unavailable. A move part's acknowledgement advances the current window at
  once; peer move notices have a one-minute deadline only while moves are active; a destination known away
  isn't asked for a backup's run proof until it returns. A fully held or known-away owner waits for a
  routing event.
- **Everything else** (held bot edits, queue limits, late answers, peer waiting, sign-ins, holders, Git,
  skill trash, Vault SSH agents, followed lists) uses store, session, process and filesystem
  changes, and an actual expiry or retry only.

**Shared file watches.** Each runtime owns one native watcher, opened lazily (one inotify instance, one
FSEvents stream, one Windows registry) and one polling fallback for unsupported paths. A recursive
ancestor covers its descendants; releasing it rearms children subscribed on their own before a rescan is
reported. Root changes and native errors invalidate registrations so a retry watches the new folder. On
Linux a completed in-place write arrives as an access notification: keep that close-write event, ignore
plain reads and opens. SQLite's `-shm` is never told either: opening a database to read it writes that file. A rescan must not invalidate unrelated inventory. Never open an inotify instance
per subscription: WSL hit the 128-per-user limit. Index revisions use the retained-change stamp (Unix
inode change time; Windows directory write time plus identity), never a Windows change time that
startup ACL changes bump.

**Relay backpressure.** The relay's bounded durable-event queue (128) must never end the connection owner
when full: park input until the consumer has room, keep event order, and keep handling trust, mail and
close commands so a consumer waiting on its own command cannot deadlock. A new session start under
pressure gets a transient busy answer. A socket failure drains accepted events, resets sessions and
reconnects. Peer publication coalesces the latest projection without losing explicit refresh, Connect,
move and reconnect intents; Connect waits for its published state before answering 202.

**Waits that are real traffic; an idle optimization must not remove them:**

- Relay keepalive and reconnect backoff (even a single computer may receive clients or an invitation);
  live peer-copy heartbeat while members are connected (released peers age copies); active move notice
  expiry and paired-trust grace.
- Line, streaming HTTP and SSE heartbeat and retention, per client; the keepalive interval is part of the
  client contract.
- Usage: connected-peer digests, grant/away expiry, rate-limit reset and demand deadlines, the Grok Build HTTP
  refresh for a connected client, the price lookup; none with no reachable members.
- Installer, shared numbering forward, release and keeper handover: transaction
  resend or timeout, only while the transaction exists.
- Move data-stream keepalives; lock, stop and settlement waits inside their calls; native agent RPC
  acknowledgements, turn deadlines, steer receipts, model-tool retries and active terminal list reads.
- Vault ask patience is a real request deadline, not started at resident startup. A released watch's
  500 ms grace expires once; a failed native watcher gets a recovery deadline, a working one none.
- Command output follow runs only for a live Claude command read with `get_task_output`.

**Background priority.** Agent process trees run at low priority: utility QoS and nice 20 on Mac, nice 15
and idle I/O where allowed on Linux, below-normal jobs on Windows. The resident, keeper, holders and
user-opened terminals stay ordinary. New background work waits for critical memory pressure to clear. No
live promotion (undoing nice needs privilege and gives new children the wrong class). Processes start
through `kuvo_os::process::Spawn`: the caller knows foreground from background, the seam sets priority.
Kuvo started or restarted from an agent's shell doesn't stay low: `kuvo-start keep` raises itself as root,
else has the updater (Linux) or launchd (Mac) start the keeper; the resident and the native keeper raise
themselves where the system lets them, on Windows also from Task Scheduler's below-normal class.
Codex's Keychain and sign-in helpers are direct platform commands outside it.

**Side-by-side agent updates.** Updating a coding agent stages the new version beside a running older one
under `run/agents/programs/<program>/v_<key>/`, switches new turns at once, lets running turns finish on
their own version under a shared OS file lease each holder holds, deletes old versions on last release
and at startup, and runs one update per program at a time.

## 6. Release decisions

- One box: no release mixes TypeScript and Rust boxes; the move is the box's own. Rust is the sole box
  source; the signed transition pack for the last TypeScript beta stays and is never rebuilt.
- Follow [Windows signing](../releases.md) when packaging the desktop.
