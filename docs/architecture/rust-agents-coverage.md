# Rust agent foundation coverage

Phase 4.1 is split into holder transport (4.1a), resident runtime and accounts
(4.1b), and tools and sidecar (4.1c). The five vendor adapters are 4.2–4.5.
The OpenCode process stays under the engine supervisor. Its agent tool entry
and the model and session projections share the resident routes.

## Holder transport

| Case | Boundary and outcome |
|---|---|
| H1 | [Agents conformance](../../protocol/conformance/holder.test.mjs). A successor replays an active turn, receives an acknowledged open ask again, answers once, and takes the same child to its end. Wrong keys and older generations are refused. The old controller is fenced. The finished holder removes its live journal and record. |
| H2 | A five-megabyte line and the following line reach the current controller with a tiny journal. A complete replay request for the pruned range is refused, and the current controller can still write. |
| H3 | The live controller receives a control request in the Claude framing mode. The replay omits it so the CLI can redeliver it on reinitialization. |
| H4 | A pinned turn streams over five megabytes, replays each line in order, and releases the pin and compacts on the successor's command. |
| H5 | Two successors offer the same generation. Only one can send input after taking control. |
| H6 | An orphan closes its agent's stdin and removes its recovery files. |
| H7 | A detached agent finishes. The next controller reads its last output and exit without starting another child. |
| H8 | Stopping the agent also closes the listener owned by its subprocess. |
| H9 | Backpressure from an old controller cannot block a successor from replaying the journal and reading new output. |
| H10 | A raw worker keeps blank lines and carriage returns when streaming and when replaying. |
| H11 | A disconnected holder with a full, pinned journal still stops its agent when it times out. |
| H12 | An agent exits while a descendant in its own session keeps its output open. The controller hears the exit within the TypeScript holder's two-second allowance. |
| H13 | Rust retains the finished holder's private journal apart from recovery files, with the sessions it carried and its last sequence and acknowledgement in the lifecycle log. Old journals are pruned. |
| H14 | A holder whose computer has asked it to stop refuses a successor while its old agent is still exiting. A rapid restart cannot adopt the agent with closed stdin. |
| R1 | [Rust controller process test](../../box/crates/kuvo-box/tests/agent_holders.rs). Kill the original controller while the stand-in agent waits for a reply. A replacement controller launched from another release directory reads the record, replays the turn, answers the ask, and checks that both PIDs are unchanged. This tests the process and wire boundary used by a resident replacement. The test uses the same Rust build in both directories. |
| R2 | The Rust controller scans a scratch recovery directory with a stale Rust record and a TypeScript record. It returns neither as adoptable and leaves the TypeScript record untouched. Unix removes the stale Rust files. Native Windows preserves files when it cannot match the recorded start identity. |
| R3 | [Bounded journal scenarios](../../box/crates/kuvo-box/tests/codex_holder_pin.rs). A long acknowledged stream trims as it runs; a detached or stalled controller cannot stop the agent at the cap. The successor sees the missing range and still hears an outstanding request. Finishing the active turn releases the replay reservation. An acknowledged but retained terminal event still reaches the recovering resident. A predecessor without the bounded-journal policy retires after its saved turn is released. |
| R4 | The keeper switches residents after an active turn has exceeded its replay budget: the same holder and child finish, the saved prefix stays, a gap notice separates it from the new output, and the turn completes once. |

The holder uses the existing OS socket and process-group abstractions. Windows
uses a same-SID named pipe derived from the computer's persisted socket key.
The holder uses a separate secret to authenticate the controller. The wire
remains `hold/1`. The recovery record includes the Rust holder format marker and OS process start identity, and only those records
are adoption candidates. The Rust controller gets exclusive socket halves
and the holder gives each direction bounded queues. Replay reads the disk
journal through its index. The adapter supplies the rule for which
outstanding request methods can survive a transfer.

The journal is a byte-bounded replay buffer, not a permanent output log.
Acknowledgements release the received prefix except for checkpoints still
needed to reconstruct active turns and their children. A handover reservation
does not enlarge the buffer or gate the agent's stdout. If a range no longer
fits, the oldest lines go first, preferring acknowledged lines, and the
holder records the missing sequence range. Outstanding JSON-RPC requests
can still be replayed by ID. An unresponsive controller does not stop the
agent's pipe; it receives a terminal gap marker if it loses unread output.

On recovery the resident asks for the active range, accepting a gap and the
actual restart cursor when the range has been evicted. The conversation
keeps saved rows before appending a notice and the surviving output. Receipt
acknowledgements are not durable projection checkpoints: the retained suffix
is replayed even if it was acknowledged, so a retained turn completion is
not skipped. The notice explains that the suffix may overlap saved rows.
The optional
hold/1 recovery fields leave intact-range replay compatible with older
controllers. A holder record without the bounded-journal policy identifies a
predecessor that must be unpinned and retired when its retained work ends;
new work does not need to wait for it.

For local delivery diagnosis, Rust keeps nonempty closed journals in
`run/agents/hold/evidence/<holder-id>.journal`, separate from the live files.
On holder cleanup it retains at most 16 journals, 128 MB total, and prunes
journals whose last write was over seven days ago. No idle timer is needed.
The adjacent `lifecycle.log` associates holder IDs and sequence positions
with conversation IDs, even after the controller clears its turn metadata.
These diagnostics stay in the computer's private home; the authentication
key and the live recovery record are not archived.

The resident also keeps the original first-heard time of an ask in its
conversation's `ask-times.json` (at most the latest 256 ask IDs). A recovered
ask keeps this time in both its card and the session list. Replaying a held
turn likewise keeps the saved times of its transcript rows and their parts,
while new output takes its own time.

## Verification

| Platform | TypeScript holder conformance | Rust holder conformance | Rust controller process tests |
|---|---:|---:|---:|
| macOS | 12/12 | 12/12 | 2/2 |
| Linux x86-64, lokum | — | 12/12 | 2/2 |
| WSL2, Ubuntu 24.04 | — | 12/12 | 2/2 |
| Native Windows x64 | — | 12/12 | 2/2 |

Linux and WSL used the same static musl build compiled on the Mac. The native
Windows run used static libunwind and the pinned Node 24 runner. The workspace
compile check, targeted Clippy with warnings denied, and TypeScript check passed.

The two H1 transcript files matched byte for byte after substituting the PIDs.
They include wire messages in both directions, the on-disk journal text, the
updated recovery metadata and generation, and the absence of the temporary
files after exit. To reproduce, set `KUVO_CONFORMANCE_AREA=agents` and
`KUVO_CONFORMANCE_HOLDER_TRANSCRIPT` to a new file for each binary before
running `node --test protocol/conformance`, then compare those two files.

The Rust holder applies a size limit to local frames and bootstrap data. It
also cleans up its owned process tree after the agent exits. Windows uses job
termination for a stop and a numeric exit status. POSIX signals remain
available on Unix.

## Resident runtime progress (4.1b)

The account index uses the saved `agents/accounts.json` format. The tests
read a legacy array, retain an added account's original home and unknown
fields, and refuse to rewrite a future-version index. A new account gets
its own folder and provider ID. The default account keeps its provider ID
and leaves home selection to the adapter.

The shared roster instantiates a factory for each configured account. It
keeps an adapter and its cached answers when the account label changes.
Account checks keep the last sign-in after a transient failure and ignore
an answer begun before credentials changed. A failed model lookup keeps
only the same account's previous catalog. The sign-in attempt book scopes
status, completion and cancellation to the initiating provider and accepts
a late-page code when the adapter says a code is needed.

The Rust controller replacement scenario now calls `Runtime::activate`.
It builds the stand-in adapter's roster, uses the recorded provider to find
it, and starts replay at the oldest active turn's cursor when it is retained,
or resumes with an explicit gap when it has been evicted. The saved session header reader supplies the
working directory without opening the transcript. The keeper switch case
passed on macOS, Linux (lokum), WSL2 and native Windows. It replaced the
resident during a running fixture turn and checked that the same holder
and child finished it. Authenticated keeper and resident proof belongs to
4.4.

On all four platforms, the foundation passed seven account tests, two
resident dispatcher tests, three holder process tests and twelve binary
conformance cases. The account fixture ran against both boxes on macOS.
The normalized HTTP replies and saved files matched, including the
legacy account home.

The vendor entry point is `Agent::open_thread`. Each thread receives a
new prompt or attaches the resident's sink to a recovered turn through
`Thread::start`. The sink handles transcript events, vendor-state
checkpoints and independent permission and question promises.

Saved-session checks read the bridge's header, native conversation state,
legacy JSON transcript and SQLite transcript. The binary transcript case
pages a saved conversation in both directions on both boxes. The replies
and unchanged transcript files match. On the first write Rust stages a
legacy import beside the original array and publishes it after commit.
Updates keep the existing message's position and carry the bridge's
usage and artifact projections. A late checkpoint or transcript write
after deletion cannot recreate the conversation.

The resident turn sink waits for a transcript writer to acknowledge each
event and saves native state before acknowledging that checkpoint.
Permission and form requests are scoped to their session and turn.
Tests cover withdrawing an ask, duplicate request IDs in separate
sessions, denying a late ask, and withholding acknowledgement until a
checkpoint has been written.

The transcript and sink checkpoint passed on macOS, Linux (lokum), WSL2
and native Windows. The two-box transcript fixture compared five HTTP
responses and the saved SQLite bytes, and the account fixture compared
the normalized replies and account index.

4.1b owns the read-only Blocks loader, command analysis and preflight
evaluation. The Rust tests cover the four command parsing cases in
`bridge.test.ts` and the `Sessions.checkPermission` cases for Blocks,
unavailable settings, native Plan mode, Auto outside the sandbox and
paths outside the project. Row 6.1 owns editing Blocks, the Settings
pages and sandbox setup and can reuse this evaluator.

The resident starts and interrupts a saved coding-agent session through
the compatibility routes. The macOS binary case follows a stand-in
through two turns and checks the saved conversation and vendor state.
The keeper case also checks that its replacement resident connects the
recovered adapter to the shared sink and saves the replayed text and
final outcome. The holder and child PIDs are unchanged. The controller
contract and roster factory signature are unchanged.

The compatibility permission and form routes now use the resident's
ask book. The macOS fixture sees a running coding-agent session in the
shared session list, changes Blocks while that turn is asking, and
verifies that an attempted approval cannot release the action. It then
rejects the ask and checks that a delayed reply cannot answer it again.
Unified ask cards and delivery routes remain open.

The shared session actions work on coding-agent conversations too.
`kuvo/sessions/<id>` with its `actions`, `rename`, `pin` and `archive`
finds the conversation with the agents before asking the engine. The
saved header keeps the bridge's own notes (`kuvoAgent` and a subagent's
`kuvo.messages`) when a client replaces the metadata, and reads carry the
computer's Summarize setting for Claude Code, Codex and Grok. Delete stops
a running turn first, refuses new turns meanwhile, and removes the
subagents' conversations unless a fork's steps still show them. Archive
stops a turn that waits on an approval or a question. The binary case
(`agent-sessions`) passes on both boxes and their normalized replies
match. Delete's confirmation now counts the coding agents' rows in a
worktree, as the TypeScript list does. Holding the box queue on Archive
and Stop belongs with the delivery work below. The engine's `Auto` run
that a session forgets on delete stays with Auto.

`POST kuvo/sessions` starts a coding agent's conversation on the shared
start rules (project, folder, approval, parent and wake checks). The
engine starts only when the start needs it: its own conversations, a
worktree, or a parent it keeps. The new conversation's ID uses the
engine's ascending format, its header is the bridge's, and a task's
message keeps its client notes (`kuvo.parts`) on its row. The binary
case passes on both boxes and the normalized answers, header and user
row match. Session actions, the agent start and the holder's exit allowance passed
on macOS, Linux (lokum), WSL2 and native Windows: the holder cases,
`agent-accounts` and the three `agent-sessions` cases through the binary,
and the Rust account, saved-session and ask tests.

Open: the engine's refusal for a model without an ID uses
different words from the TypeScript model rule (engine start, 3.2), and
wake-up notes on a coding agent's conversation wait for the shared note
writer.

Each agent's native state lives in its own slot of the bridge's
`agent.json` (`threads.<provider>.state`), beside the inbox, Undo notes
and the other agents' slots. A turn opens with its agent's slot, and a
checkpoint rewrites only that slot. A conversation from before slots
gives its single state to the agent that wrote its last reply, as the
bridge does, the first time the record is saved.

Each conversation has a line of messages waiting for its agent, kept in
`agent.json` (`inbox`) in the bridge's shape (`kuvo_agents::inbox`). The
resident's sessions apply the bridge's rules to it: a message goes into the
turn under way where its agent takes one partway, now when nothing runs
(a queued one too, unless others wait before it), or after the turn; a turn
that ends on its own starts the next, steered ones first; a Stop or an
error holds what waits until Steer or Send Now; one sent twice goes once;
one handed to the turn and taken back meanwhile is sent if the agent took
it and cancelled if it didn't; a text file goes into the words. An
uncertain handoff saves its receipt before the message is sent
(`ActiveTurn::steer_receipt`), keeps everything behind it waiting, and is
settled from the agent's own conversation every second, never by sending
it again, also by the next resident. A message whose agent can't start is
kept, failed. A handoff token the box cancelled refuses its late message.
Twenty Rust scenarios with a scripted agent (`kuvo_agents/tests/inbox.rs`)
port `sessions.test.ts` cases 3–7, 10, 11, 13–17, 48 and 54–58 and 61, and
Codex's uncertain-handoff rule. A twenty-first case ports case 18 and
bab62eb80: deleting waits eight seconds for a turn that won't stop, and its
late finish can't write the conversation again. They passed on macOS, Linux (lokum), WSL2
and native Windows with the agent conformance areas. The compatibility prompt route now puts the
message in the line (`delivery`, `metadata`, `handoffToken`) and interrupt
takes `resume`.

The shared conversation routes reach that line too. The box's queue
(`kuvo/sessions/<id>/send`, `queue`, `queue/<item>/steer|now`, `reorder`,
removal, `stop` and `queue/resume`) asks one typed target for a
conversation, the engine's inbox or the coding agents' line, the same
questions: what waits, steer or queue one, take one back, stop with or
without resuming, whether it runs, its recent rows and its transcript. The
agents' line and turn events reach the queue in the engine's words
(`session.inbox.*`, `session.execution.*`, `session.idle`), so Stop holds
and a turn's end drains as for the engine's conversations. A handoff to the
agents waits on the resident's own process. The binary case (the stand-in
agent, Rust only) sends through `send`, queues behind a running turn, sees
the item in the queue, stops, finds it held, resumes, and sees it go as the
next turn; it passed on macOS, Linux (lokum), WSL2 and native Windows. The
engine conformance areas give the same results as before. Moves and
wake-ups into a coding agent's conversation still go through the engine and
remain open, as do Auto and summaries.

Turns go on through a resident update. The resident that makes way hands
each turn going on in a held agent to the next one
(`run/agents-handover.json`, read once). The handover holds the asks the
turn was waiting on and the approvals you gave for the rest of it. After
that, the old resident answers nothing that is waiting. It doesn't turn asks
down as it goes, so the agent hears only the next resident's answer. A
message waiting behind a turn whose agent won't go on with it is kept for
the next resident and marked steered. So is one sent while the resident
makes way. The next resident sends them once, in order, as it starts.

A resident knows it makes way, rather than stopping for good, from one signal
whichever keeper runs it (Kuvo Helper on a Mac, the shell keeper on Linux,
`kuvo-box keep` on native Windows): `run/next-resident.json` names it,
written by the step that starts the switch (the shell keeper's switch, or the
Rust keeper's stop for a switch or a rollback) before it begins to stop.
Turned off, paused or stopped here, or a Rust keeper stopping it for good,
always wins. A case holds a Claude turn on its question across a signed
switch under each of the three keepers.

The next resident takes up its agents' turns before anything else starts.
Each turn runs as a turn of the message that began it, if that turn is still
the conversation's last, still open, and on the same agent. Otherwise the
adapter is told to let its agent go (`Adoption::let_go`). Adapters keep their
own ask IDs, so a replayed ask shows once, under the ID it had before. A
client's read of the approvals waits up to ten seconds for the asks the
earlier resident showed; `?live=1` doesn't wait. An answer for an ask that
isn't waiting is refused.

A take-up that fails keeps what was shown of the turn, with its tools
stopped and its steps closed, and ends it as failed. One that goes through
writes the turn again from the agent's lines, by the same IDs, and drops the
rows the replay didn't write again. At start, a turn no agent goes on with is
closed as the bridge closes it (`interrupted`, reason `restart`), and a
summary waiting for it is dropped. A turn whose agent couldn't start, or
stopped reporting, ends as failed in its conversation.

Five Rust scenarios (`kuvo_agents/tests/updates.rs`) port
`held-resume.test.ts` 1–3 and `sessions.test.ts` 8, and carry an ask and an
approval through the handover. The binary case (`agent-turn-fixture` 4)
replaces the resident while a held stand-in's turn waits on an approval,
through the shared JSON-RPC connection. The stand-in's replay comes a second
late, yet the next resident's first read shows the ask once. A stale answer
is refused, the answer reaches the agent once, and the message queued before
the update goes next, once. Without the wait, that first read is empty. The
keeper switch case still passes. The update scenarios and all four
`agent-turn-fixture` cases passed on macOS, Linux (lokum), WSL2 and native
Windows, with the holder, account, saved-session, line and agent conformance
cases. On Windows the test harness stops the resident by force, so nothing is
handed over there. The ask still comes again, and the case waits for it.

The current beta's golden home (`compat/current-world.ts`) now also keeps a
waiting message and an agent's slot in its coding-agent conversation, written
by the TypeScript store. The `agent-sessions` case copies that conversation,
its account index and the account's folder into a fresh home and opens them
through either box. Both close the conversation's open turn as a restart's
and keep its waiting message, its agent's slot and the account index. Their
normalized answers and files match. The traces differ only in the run's
scratch folder, the generated account ID, and an empty Undo record
(`snapshots`) that the bridge adds as it closes the turn; Undo is row 4.6.

Carried to the rows that bring them:

- Production vendor factory registration, as each adapter lands (4.2–4.5). Codex's is in (4.2).
- `sessions.test.ts` 9 (a program update's drain) is ported to
  `kuvo_agents/tests/inbox.rs` (4.2), with a second case: a message sent while
  its program updates, even one steered into a turn under way, waits in line,
  kept, and goes once the update lets it go. `SessionRuns::hold_program` holds
  the program's turns for every account with it until those under way finish
  (here, or in an agent kept running across residents), or fails at its
  deadline and lets them go. An installer an earlier resident left running
  (`agents/program-installing`) holds them too. 12 (a model whose account is signed out) is ported to agents-codex on
  both boxes. Before a turn its agent is asked (not one taken up), an agent
  installed and signed out, as last known and asked anew (at most 10 s each),
  turns it away at once as failed (`signin`, naming the computer). This is
  shared, for every agent (`SessionRuns::signed_out`).
- 59–60 and 127–139: see the sessions row above. The handing cases are ported
  (4.2); turns an agent begins on its own go with the agents that begin them
  (Claude Code's with 4.6, the ACP agents' in 4.3), and kept files and the
  handover with 4.6.
- Moves and wake-ups into a coding agent's conversation: 4.6, with carry and
  handover.

## Tools, shared RPC and sidecar progress (4.1c)

`kuvo_agents::rpc` is the agent-neutral JSON-RPC connection over a held
agent's lines: bare messages for Codex's app-server and `jsonrpc: "2.0"`
for ACP agents. One task owns the holder's input and output, numbers
requests from a chosen first ID, and hands the agent's own requests and
notifications to the adapter, which answers by ID. It reads each journal
line once unless the holder sends an unanswered request again,
acknowledges what it took in every 200 ms and before it lets go, and
keeps the last 8,000 characters of stderr. An answer after a timeout, or
to an earlier resident's request, reaches the adapter as a stray. An
exit ends open requests with the last three stderr lines or the exit
code. A lost holder connection ends them as exit -1 (`lost`); a fenced
one hands the agent over quietly. Six scenarios cover these rules and a
process test runs a request, the agent's own request and its exit
through a real holder. The holder suite's first two TypeScript cases
(offset first IDs, a fenced connection, a successor answering) map to
them.

`kuvo_agents::runtime_packages` installs an agent's npm packages (the
Cursor SDK for its Bun sidecar) the first time they are needed, into
`runtime/<agent>`, with the engine's Bun, its cache in the box's own
folder and emptied after each install, one install per agent at a time,
and the same `package.json` and messages as the bridge. Unlike the
bridge, it stages the install beside the folder and publishes it with a
rename, and retires an old folder by renaming it before deleting it, so
an interruption never leaves a folder whose versions look installed. Two
scenarios run it with a stand-in installer. The bridge has no tests of
its own for this.

`kuvo-box mcp` is the stdio MCP forwarder an agent starts in its sandbox
(`kuvo_agents::tool_forwarder`). It sends each message to the tools
relay with the session's key, never through a proxy, keeps the relay's
MCP session, and forwards a cancel only for a call still open. While the
relay restarts it waits up to 80 seconds and sends a call again with the
same `kuvo.operation`; a browser call is never sent twice. Three
scenarios against a stand-in relay cover these rules, including
[toolrelay](../../box/test/agents/toolrelay.test.ts) case 1. When the
tool's time runs out it answers "Kuvo Code's tools didn't answer."
where the bridge's script passed on its timer's abort message. The
relay itself (keys, programs, the computer's MCP servers and stand-ins,
cases 2–9) and the browser's MCP mode remain open.

The agent-slot store, the JSON-RPC connection (with its real-holder
process test), the runtime package installer and the stdio forwarder
passed on macOS, Linux (lokum), WSL2 and native Windows.

`kuvo_agents::tool_relay` is the relay itself, for Kuvo Code's tools. It
listens on 127.0.0.1 and gives each conversation a key of its own, which
stays while any of its agents' threads holds it. The address and keys are
kept in `run/agents/relay.json`, so an agent held through an update reaches
its tools at the same address with the same key. The next resident keeps
only the keys of the conversations whose agents it took up. Each call is
its own conversation's whatever it names, with an operation of its own: a
forwarder's operation is kept, so a call sent again after a restart is done
once.

On a computer the tools are a program run outside the sandbox, one per
conversation, shared by its agent's connections. Their requests are
numbered anew, so a cancel reaches only its own connection's call. What the
program asks the agent is refused at once, and a call past its time is
cancelled there.

Five scenarios with stand-in tools port toolrelay cases 2–6; the stand-in
program is the test binary itself. Cases 7 and 8 are not ported: no caller
since the Swift app was dropped. They cover an app's own tools server (the
bridge's `PUT kuvo/tools`, which only the Swift app sent) and the desktop
compatibility path that only that server's tools took.

The computer's own MCP servers are relayed too, each at `/mcp/<name>`, to
every agent. The agent is given only the relay's address and its
conversation's key. A command's server starts for each of an agent's
connections, found on the `PATH`, with its keys and the conversation in its
environment, and stops when the agent leaves it. A URL's server is reached
with its headers, and the relay reads its start before passing it on. A
server that can't be reached, or won't start, or turns down its sign-in
doesn't stop the turn: the agent connects to a stand-in of the relay's own
with no tools, whose instructions say why, and a call that fails partway
says why as the tool's error. A turned-down sign-in is renewed and tried
again, and the host is asked once, for each setup, to connect the server
again. Once the server is set right, the agent is given it at another
address and connects afresh.

What the servers are and how they're renewed comes from a host trait
(`ServerHost`). So does running a command in the sandbox: the engine
supplies the servers (3.x) and the sandbox supplies the command runner
(6.1). Three scenarios cover an unreachable server, the sign-in loop (the
bridge's `relay-live` case) and command servers per connection. The
relay's nine scenarios passed on macOS, Linux (lokum), WSL2 and native
Windows, with the agent conformance areas. The update case now also checks
that both turns' holders end with their turns.

A server the relay stood in for because it couldn't be reached or start
is checked again at an agent's next message: connected to and let go. The
message waits a second at most for the answer, and the check goes on
without it. One still not there is checked a few minutes on, then twice as
long each time, up to half an hour; a change to how it's set up checks it
at once. Once it answers, its agent is given it afresh. A command's server
no connection has used for an hour stops. Four scenarios port the `acp`
cases for these (given afresh once it answers, not holding a message up,
not started again at each message and checked less often) and the idle
stop.

The resident starts the relay with its address and keys in
`run/agents/relay.json`. On a computer it listens at once where it was,
keeping only the keys of the conversations whose agents it took up; the
update case checks that it keeps its port. The computer's servers come from
the engine while it runs (never started for them): its settings for the
conversation's folder, in the engine's order, without Kuvo Code's own,
those turned off or a marketplace app the folder's scope leaves out, with
your sign-ins added and renewed as they run out. They're read again at most
every few seconds, and the last known stay while the engine can't say. A
refused sign-in connects the server again for the folder and for the
engine. Kuvo Code's own tools are the program the engine's settings name
(`kuvo-browser`). An agent in the sandbox reaches them through
`kuvo-box mcp`, which forwards to the relay and waits for it through an
update. Every resident runs in a box home of its own, a Mac's too, as the
bridge did (its keeper starts it as a machine's in every home), so this
holds on a Mac as on any computer. Three scenarios cover the engine's
servers, connecting again and what an agent is given. An agent-turn case
on a Mac home shows it end to end: a held agent in the sandbox calls a
tool through the forwarder before the resident is replaced and again
after, and both calls reach Kuvo Code's tools as its conversation's.

What later rows plug in:

- **4.2–4.5 (each adapter):** the factory takes the resident's `ToolRelay`.
  For each thread it calls `agent_tools(session, holder, fenced)` for Kuvo
  Code's tools, `computer_servers(directory)` and
  `relayed_servers(session, holder, directory, &found, brief)` for the
  computer's (`brief` for ACP agents), and `servers_key` at each turn to
  decide whether to start its agent again. It calls `drop_relayed` when the
  thread ends.
- **6.1 (sandbox):** a `Sandbox` launcher given to `EngineServers::new`
  runs a command's server in the box's sandbox (toolrelay case 9). Until
  then a command's server runs as it is.
- **6.4 (browser keeper):** the engine's start settings name the
  `kuvo-browser` program (`ToolPlaces::set_program_settings`), with
  `engine-own-tools`.

## TypeScript scenario inventory

### Holders, reload and repair

Case numbers use the order in the cited source file.

| TypeScript source | Port and remaining owner |
|---|---|
| [hold.test.ts](../../box/test/agents/hold.test.ts), 19 | 1 → R1, diagnostic events checked through H7. 2 → H1. 3 → H7. 4–5 → H2. 6–7 → H4. 8 → `acp::antigravity::forget_releases` (unit test, 4.3): an earlier Antigravity release stays until the kept one is whole and no holder may use it. 9 → H4. 10 → H2. 11 → H8. 12 → H9. 13 → H5. 14 → R2. 15 → H6 and H11. 16 → H1. 17 → H3. 18 → socket path fallback integration (4.1b). 19 → startup cancellation and fallback (4.1b). |
| [held-resume.test.ts](../../box/test/agents/held-resume.test.ts), 3 | 1–3 → `kuvo_agents/tests/updates.rs`, with `agent-turn-fixture` 4 through the binary. R1 covers the underlying process and replay. |
| [hold-claude.test.ts](../../box/test/agents/hold-claude.test.ts), 1 | H3 covers holder suppression, with real CLI reconnection and request cancellation in 4.4. |
| [bridge-update.test.ts](../../box/test/agents/bridge-update.test.ts), 2 and [bridge-update-cursor.test.ts](../../box/test/agents/bridge-update-cursor.test.ts), 2 | Holder continuity → R1. Adapter readiness, same conversation and next-turn reuse → 4.1b, 4.2, 4.4 and 4.5. |
| [agents-renewal.test.js](../../box/bridge-tests/agents-renewal.test.js), 4 and [update-stops-nothing.test.js](../../box/bridge-tests/update-stops-nothing.test.js), 5 | R1 covers the holder portion of replacement. Resident admission, actual keeper selection, readiness and rollback → 4.1b and 7.2. The historical bridge-specific standby, bridge build, pre-holder switch and quiet-stop rules belong to the TypeScript transition in 9.1. |
| [folder-version.test.js](../../box/bridge-tests/folder-version.test.js), lines 287, 301 and 326 | Runtime startup relies on the resident's layout gate. The agent-runtime assertion belongs to 4.1b. Keeper and release trial rollback → 7.1 and 7.2. |
| [peers.test.js](../../box/bridge-tests/peers.test.js), 17 | Local live coding-agent status feeds the resident's peer status (4.1b). Legacy machine roster → 2.6 and 7.3. |

### Accounts, roster, tools and sidecar

| TypeScript source | Remaining owner |
|---|---|
| [accounts-check](../../box/test/agents/accounts-check.test.ts), 20, [account-refresh](../../box/test/agents/account-refresh.test.ts), 8, [added-account-route](../../box/test/agents/added-account-route.test.ts), 3, [own-homes](../../box/test/agents/own-homes.test.ts), 4, and [signin-mode](../../box/test/agents/signin-mode.test.ts), 3 | 4.1b owns account index, home selection, checks, catalog cache and sign-in state. Vendor sign-in commands and authentication messages → 4.2–4.5. Accounts-check 18 covers Work Queue GitHub authorization in 5.2. |
| [sign-in.test.js](../../box/bridge-tests/sign-in.test.js), 11 | Agent route cases 2–4, 8 and 10–11 → 4.1b. OpenCode methods and status → 3.2. Setup and remote transport assertions use the resident dispatcher. |
| [renewal](../../box/test/agents/renewal.test.ts), 14, [sandbox-claude-renewal](../../box/test/sandbox-claude-renewal.test.ts), [program-updates](../../box/test/agents/program-updates.test.ts), 9, [update-notices](../../box/test/agents/update-notices.test.ts), 4, and [claude-mac-update](../../box/test/agents/claude-mac-update.test.ts), 3 | 4.1b owns shared renewal scheduling and roster updates. Provider commands and policies → 4.2–4.5, sandbox → 6.1, full release workflow → 7.2. The program updater, its drain, its routes, the Accounts rows' versions and update notices are 4.2's (program-updates and update-notices). Grok's and Antigravity's `Agent::program` are 4.3's (`Flavour::program`), with no case yet. |
| [toolrelay](../../box/test/agents/toolrelay.test.ts), 9 | 1 → `kuvo_agents/tests/tool_forwarder.rs`; 2–6 and `relay-live` 1 → `kuvo_agents/tests/tool_relay.rs`, with the relay's parts of four `acp` cases (re-checks and the idle stop). 7 and 8 not ported: no caller since the Swift app was dropped. 9 with 6.1. Tool handlers remain with their service or work area. Compatibility removal and sandbox allowlists → 7.3 and 6.1. |
| [engine-own-tools](../../box/test/engine-own-tools.test.ts), 4 | 6.4: the browser keeper owns the `kuvo-browser` tools program the engine starts with. |
| [bridge](../../box/test/agents/bridge.test.ts), 45, and [bridge.test.js](../../box/bridge-tests/bridge.test.js) | Resident route, roster and agent runtime checks → 4.1b. Tool transport and sidecar launch → 4.1c. Bridge-only HTTP hop and split process lifecycle retire with the TypeScript bridge in 9.1. |
| [sessions](../../box/test/agents/sessions.test.ts), 158 | 22 ported: 3–7, 10, 11, 13–18, 48, 54–58 and 61 to `kuvo_agents/tests/inbox.rs`, 8 to `kuvo_agents/tests/updates.rs`. 9 to `inbox.rs`, 12 to agents-codex (4.2). 59 and 133–136 to `inbox.rs` (4.2): a message taken as its turn ends goes once; Stop, with or without resume, and Send Now while one is being handed; a handed one cancelled after Send Now starts nothing later. 60 (a message its agent never got to goes with the next) is the handover's seen cursor → 4.6; Codex never reports one. Turns an agent begins on its own come from Claude Code and the ACP agents only (the reference's `onOwnTurn`): Claude Code's (127–129, 132, 137, 139's own half and 136's second half) → 4.6, and the ACP agents' are 4.3's (agents-grok); those waiting on kept files (130, 131, 138) → 4.6. Vendor wire, transcript specifics → 4.2–4.5. Carry, handover, review and subagent projection → 4.6. |
| [codex](../../box/test/agents/codex.test.ts), 121, [acp](../../box/test/agents/acp.test.ts), 73, [claude](../../box/test/agents/claude.test.ts), 136, and [cursor](../../box/test/agents/cursor.test.ts), 31 | 4.2–4.5 own vendor protocols and per-agent tests. The adapter-independent JSON-RPC seam and runtime package install belong to 4.1c. |
| [agent-tools.test.js](../../box/bridge-tests/agent-tools.test.js), [artifacts](../../box/test/artifacts.test.ts), [subagents](../../box/test/agents/subagents.test.ts), [carry-agents](../../box/test/agents/carry-agents.test.ts), [to-agents](../../box/bridge-tests/to-agents.test.js) and [agents-handover](../../box/bridge-tests/agents-handover.test.js) | Agent registration and tools dispatch share 4.1b/c. Tool handler semantics span 2.4 ownership and messages, 4.6 subagents and transfers, 5.1 starts and bot work, 5.5 artifacts, and 6.1 permissions. |
| Agent account imports in [usage tests](../../box/test/usage), and [settings-agents-live](../../box/bridge-tests/settings-agents-live.test.js) | 5.4 owns usage and limits. 6.1 owns the engine Agents settings file and the live engine settings page. Both consume 4.1b account state. |

### Cases carried from the engine coverage map

All of the following remain with the shared resident-facing runtime (4.1b),
with worktree mechanics in 6.3 and tool relay integration in 4.1c. Details
and existing partial coverage remain in [the engine map](rust-engine-coverage.md).

| TypeScript case | Number(s) |
|---|---|
| message-parts, queue-items, resident-delivery | 7; 25; 1 |
| session-actions, session-pages, session-lists | 2 and 10; 3; 14 |
| queue.test.js, start-session, typed | 44–50; 1; 5 |
| conversation-activity, session-asks | 2; 2 |
| models-offered, model-aliases | 1–2, 5, 8–9, 11–12, 14–15; 1–3 |
| worktrees | 12, 30 |
| attachment-paths, attachments-go | 1; 1–4 |
| session-models | 6–9, 11, 15–16, 18, 21, 23–24, 26–27, 31–32 |

The golden-home check above covers the account index and a saved agent
conversation. The legacy `run/agents.json` projection is the peer directory,
regenerated at start (2.6 and 7.3). Authenticated vendor runs belong to
4.2–4.5 (Claude Code's to 4.4), and live adoption during a fleet rollout to
7.2.

## Claude Code (4.4)

4.4a covers account discovery, native sign-in and the model catalog. The
[agents-claude conformance cases](../../protocol/conformance/agents-claude.test.mjs)
use the same Claude CLI stand-in with both residents. They exercise a signed-out
account, code submission and confirmation, account-specific default models,
a retained Console directory, and replacement of a saved setup token after
native sign-in. The model catalog uses Claude's initialize reply directly.
It provides a provisional list while that reply is pending.

Two more cases run a saved conversation through each resident. One starts a
new Claude conversation and saves its native ID in the agent's slot of the
session record. The other starts from a record in the slot shape
(`threads["claude-code"].state`, beside another agent's slot): both boxes
resume that Claude conversation and keep the other slot. A Rust-only case
switches the keeper between two Rust releases during a turn; the
replacement resident finishes it with the same holder and Claude process.
The TypeScript reference passes eight cases and skips the release switch;
the Rust box passes all nine.

The [live case](../../protocol/conformance/agents-claude-live.test.mjs)
(area `agents-claude-live`) runs only when `KUVO_CONFORMANCE_CLAUDE` names
a launcher for a signed-in, isolated Claude Code. A real Haiku turn waits on
an approval to run a harmless command while the keeper switches Rust
releases. The replacement resident shows the same approval again and
answers it. The same holder and Claude process run the command and finish
the turn.

4.4b's [holder scenario](../../box/crates/kuvo-box/tests/claude_threads.rs)
runs two Rust runtimes against the same external fixture. It verifies the
holder and child PIDs across adoption, replays text with its holder position,
withdraws an old hook, redelivers one open approval, and persists an
Allow Always suggestion only for the session. It also completes a late
steered message, withdraws an ask on cancellation or Stop, stores the native
ID from `/clear`, resumes that ID after process shutdown, and redacts a
credential from the departing process's diagnostics.

[agents-claude-turns](../../protocol/conformance/agents-claude-turns.test.mjs)
ports `claude.test.ts` scenarios to both boxes. A scripted stand-in plays
each scenario's Claude Code lines and records what it reads, and the cases
check the saved transcript, the session's totals and the asks. Rust now
follows the reference adapter's projection: tools as the app names them,
an edit's file change from Claude Code's own hunks, a command's output and
notes, server tool results, Claude Code's notes, retries and limit
warnings, and summaries it makes by itself. A turn paid by an API key adds
what Claude Code says it cost. The shared turn projection gained
`TurnEvent::Cost` (additive) and the session's token and cost totals.
Tools still running when a turn ends are stopped. A summary reported only
once it's done gets its own row. A repeated note is written once. Stop
tells Claude Code no for an open ask.

`POST kuvo/agents/api/session/:id/compact` is now declared with the other
coding-agent session routes, and the Rust resident serves it from the shared
session runs. A summary goes first in line, now or once the turn under way
ends. It is refused in the reference bridge's words for a subagent's
conversation, a model whose agent isn't here, an agent that only summarizes
by itself (`Agent::compacts`, false unless an adapter says so), a
conversation the agent hasn't started, and a pending undo. The Rust resident
counts a conversation as started when the agent's slot has vendor state,
because Rust has no handover `seen` cursor yet. 4.6 owns that cursor. The
case "one whose agent has a conversation saved but hasn't seen this one is
refused, saying why" passes on the reference and is a `todo` on Rust until
4.6 makes it pass. The summary's row carries
its own ID with `reason: "manual"`, and the conversation's last outcome stays
as it was. The Rust session store keeps a
transcript's data pictures as files under `attachments/<session>/transcript-pictures`,
as the reference store does.

For the permission cases, the reference bridge gets the computer's settings
from a small engine stand-in that serves `box/opencode.json`, the file the
Rust resident reads Blocks from. The Rust resident gained these, all
agent-neutral:
- A card names its step and tool call (`source`).
- A question turned down with words passes those words to the agent.
- A path outside the project is asked as `external_directory` when your
  rules ask about working there (`TurnPolicy::card`, defaulting to the ask
  as it is).
- `POST kuvo/agents/api/session/:id/agent` changes a conversation's mode
  with an `agent-switched` row, as the reference does. It is declared with
  the other session routes.

Claude Code is started in its permission mode (`--permission-mode`). Its
hook leaves a plan-mode edit to it, and its own background output under
`/tmp/claude-<uid>` counts as its own.

Seen once: on lokum, in a one-CPU container, at d50d27912, "the Rust keeper
keeps an actual Claude adapter turn across a release switch" failed with
`The replacement resident never finished the held turn.` (adapter.mjs
`until`, agents-claude.test.mjs:205), after 32.5 s. Two reruns of the same
build passed, as did WSL and native Windows. It failed again at 058ce659d
and at 6aa76a156, the second time with the case's new report: the first resident had ended the
turn as failed ("The adapter stopped reporting its turn.") and the next one
never took it up. Cause: once the holder confirmed the handover, the first
resident's Claude thread dropped the turn's sink. Its turn runtime then read
the closed channel as an agent gone quiet, and wrote a failed end before that
resident exited. The failure needed the resident to live on briefly after the
handover, which one CPU allowed. A handed-over turn's sink now stays open for
as long as that resident is there. The holder scenario checks this, and the
keeper case reports the last rows, what Claude Code heard and the keeper's
log if it ever fails.

A turn's end is written before its Claude Code's holder hears that it ended.
If the resident goes between the two, the next resident finds a holder still
in a turn that has ended, and lets it go: that Claude Code stops, and the
conversation's next message starts one that resumes it. Before this, the
next message failed with "Claude Code has a recovered turn." Native Windows
showed this, and the holder scenario covers it.

Shared changes for 73–85: a turn its agent couldn't start ends with the
agent's own reason. Before, a closed channel could win the race and say "The
adapter stopped reporting its turn." A turn you stopped while it started, and
which then couldn't start, ends stopped (`TurnWriter::stopped`, additive). An
agent exit's end carries no error, as in the reference, which writes none for
a stopped turn.

A message handed to a running turn has a receipt before it is sent: the
UUID Claude acknowledges it by. The receipt stays unresolved while a live or
recovered turn hasn't acknowledged the message. After that, the message
counts as delivered only if Claude's transcript has it. The TypeScript
adapter has no receipts. It reports unacknowledged messages as missed when
the turn ends, and Rust keeps that path.

### TypeScript scenarios

Numbers follow source order in [claude.test.ts](../../box/test/agents/claude.test.ts).
The two rows expanded from the bot and session steering loop count separately.

| Cases | Coverage and remaining owner |
|---|---|
| 1–7 | 4.4b stream events, cancellation before launch, limit scope, error messages and expired sign-in. Skill resolution and startup cancellation also need 4.1b/c. |
| 8–10 | 4.1b route and queue recovery, including a late cancelled handoff and steering across resident reconnect. 4.4b owns the Claude stream and message acknowledgements. |
| 11–13 | The holder scenario covers 11, a late steered result, and its receipt. 4.4b owns the other steering and missed-message cases, and 4.1b owns retry of missed messages. |
| 14–28 | The background model is carried over from the reference, with Claude feeding it first. `kuvo_agents::background` is agent-neutral: commands an agent left running, with their output and Stop through the agent, and the other tasks it keeps going. The resident publishes them as the `bridge` place of `run/work/background.json`, and kuvo-box serves `kuvo/work/background`, its session and command-output routes, and their followed forms from that file, as the reference's link does. 14, 16 and 18, and 15's bar, are ported to agents-claude-turns on both boxes: a foreground command moved to the background keeps its start time; a command left running shows in the bar with what it printed until it ends; a finished one shows its final output file; and a changed summary setting doesn't end Claude Code while its command runs. 15's own turn, 17 and 27 (turns Claude Code starts on its own: offered to the conversation, its hooks held until it's taken, stopped when it isn't; between turns its hooks go by the last turn's rules) are ported to agents-claude-turns on both boxes (#5205). Not ported: the shell metadata and description on that turn's note (the resident's own-turn offer carries text only), and a turn of its own answered before your message keeping yours open (claude.test.ts 683). 19, 25 and 26 (waking the session, and its note, when Claude Code or the box stopped with work going) are 5.1's wake-ups. 20, 21 and 28 (staged Undo) and 23 (an account removed) are the session line's, 4.1b's. 22 and 24 (an update keeps the background work going) are covered by 7.2 U90: an idle held Claude process is adopted with the same command identity, start, output and Stop, without starting a turn. The engine's own place in the file (its shells and active subagents) and reading its commands' output are the engine's, with 5.1c; until then the output route says `unread` for an engine command. Subagents at work under a conversation are 4.6's to add to the model. |
| 29–42 | 4.6 subagent sessions, background lanes, messaging and handover. 4.4b supplies Claude's wire events. |
| 43–49 | Ported to agents-claude-turns on both boxes: the summary window Claude Code is started with and its setting between messages, the saved context, a tool's picture kept as a file, server tool results, its own notes, repeated hook failures and limit warnings. |
| 50 | Ported to agents-claude on both boxes. Claude's model probe asks each model's window (`set_model`, then `get_context_usage`), once per model it resolves to, and the shared catalog model carries it as `context` (additive). "Never summarize" holds only for a model of 900,000 tokens or more, as the conversation's turns or the list say; the case checks it through what Claude Code is started with. Until a turn says, a conversation's `contextWindow` is its model's listed window, as in the reference (`withContextWindow`). That read goes through the engine's sessions, which these cases run without, so only its source is checked here. |
| 51–54 | 4.4a conformance covers account-selected default aliases and the concrete name and ID of a default outside the listed models. |
| 55–57 | Ported to agents-claude on both boxes: before Claude Code has listed its models, the usual ones answer to its default and none is called default; a conversation on its default is never told a model, so Claude Code runs its own; and an older Claude Code that doesn't say how much each holds gets its list's word (a million where it says 1M, else 200,000). |
| 58–61 | 4.6 conversation transfer and chosen model across computers. 4.4b supplies Claude's native transcript and memory locations. |
| 62–66 | 4.1c MCP server wiring, status, credentials, reconnect and deadlines. 4.4b supplies Claude's control request boundary. |
| 67–72 | 4.4b Claude launch, native state and session environment. 4.1c owns relay wiring and 6.1 owns sandbox policy and launch. |
| 73–85 | Ported to agents-claude-turns: a Claude Code that stops before it takes your message fails the turn as Claude's SDK says it, with the last whole line it said. Secrets, stacks and over-long lines are left out. An earlier or replaced Claude Code's words don't count, nor does a warning from a turn that went through. One quitting after it took your message stops the turn with no error. These pass on both boxes. 82–84 too: Claude Code's words after it stopped count for as long as its holder waits (2 s), a line still coming is left out, and you can stop the turn meanwhile. The reference bridge did neither under its holder, so a piece of a secret could show. a6701cc39 fixed that: its holder waits for Claude Code's error output too, and says whether all of it came. On Windows, what Claude Code left running ends with it (its job), so nothing speaks after it, and 82 doesn't apply there. 77 and 85 need the box's sandbox: they go with 86–92, and 85's token is checked here. |
| 86–92 | 89 is ported to agents-claude on both boxes: signed out, the Claude Code a conversation has open goes, and its next message starts another. Rust stops it as you sign out; the reference stops it at that next message. 86–88 and 90–92 need the box's sandbox: its own sandbox off inside the box's, attachments copied where the sandbox reads them, starting again inside it once it's on, and a worktree's repository fences. They go with 6.1, which owns the policy and the launch (Rust has only the OS-level Seatbelt and Linux wrappers so far), and 6.3 for worktree paths. So do 77 and the sandbox half of 85. |
| 93–103 | Ported to agents-claude-turns on both boxes: Ask First, Allow Always for a command and for edits, Deny with the edit's preview, Approve All and `.env`, paths outside the project and Claude Code's own files, Blocks, Plan mode and leaving it, and questions answered, dismissed or turned down with words. |
| 104–109 | Ported to [agents-claude-turns](../../protocol/conformance/agents-claude-turns.test.mjs) on both boxes. After Stop, the reference bridge under its holder starts Claude Code again, while its own test expects the same process to take the next message. Rust does that, and only Rust checks it. |
| 110–114 | Ported to agents-claude-turns on both boxes, with a refusal for a conversation Claude Code hasn't started. |
| 115–122 | Ported to agents-claude-turns on both boxes, except the `session.compaction.*` events, which the conformance cases don't read. |
| 123–127 | Ported to agents-claude-turns on both boxes: what changed in its instructions is said once, ahead of the next message Claude Code takes, never ahead of a command you type, and not after it summarized. In 126 the reference's SDK closes Claude Code on an error result, so its turn ends as that exit and the line hands the message over again (4.1b). The Rust resident's Claude Code goes on and fails the turn, as the reference adapter's own test expects, and only Rust checks what follows. Its half for a message Claude Code never took, because it quit, waits on 4.1b's retry of missed messages. 4.6 owns carry and handover. |
| 128–131 | 131 is ported to agents-claude on both boxes: a probe for a new Claude account's models doesn't wait on one for the old account, and the old one can't change the models offered. The reference lets the old one answer and ignores it, while Rust stops it. 128–130: the adapter's side is here, and the ring is 5.4's. Claude Code's `rate_limit_event` becomes `TurnEvent::PlanLimit` (additive, agent-neutral): the windows the reference's ring keeps for one reading (`heardWindows`: id, used, minutes, resetsAt, model), with the sign-in it was heard under, as the reference's fingerprint of `.claude.json`'s account. A reading heard after the sign-in changed counts for no one. A Claude Code started under another sign-in, or one taken up whose sign-in isn't known, starts again at its next turn, going on with its conversation. The turn projection hands each reading, with the account the turn runs on, to `PlanLimits::heard`, which does nothing until 5.4 brings the ring (`Projection::with_limits`). Unit tests (`heard_windows`, the projection's hand-off) and the holder scenario cover it. 5.4 owns the ring, its generation (a reading from before the ring dropped an account), and the routes that serve it, with `TurnEvent::PlanLimit` as their input. |
| 132–136 | 4.6 subagent definition and policy projection, with 6.1 for Agents settings. |

| Other TypeScript source | Coverage and remaining owner |
|---|---|
| [claude-mac-update.test.ts](../../box/test/agents/claude-mac-update.test.ts), 3 | Cases 1–2 have 4.4a binary conformance for setup-token replacement and in-place Console import. Empty unused directories are removed. The Rust migration keeps unfamiliar files in a folder with neither marker. |
| [hold-claude.test.ts](../../box/test/agents/hold-claude.test.ts), 1 | H3 covers holder replay suppression. The 4.4b holder scenario covers reinitialization, cancellation of an old hook, and redelivery of a pending approval. |
| [claude-code.test.js](../../box/bridge-tests/claude-code.test.js), 7 | 4.6 owns the import of local Claude subagent definitions. The scanner must preserve the existing name, type, link and size limits. |
| [sessions.test.ts](../../box/test/agents/sessions.test.ts), late completion after delete and first Undo after a quit | 4.1b owns session guards and transcript loading. 4.4b provides held results and awaits durable sink events. |

A Claude sign-in that a run turns away (`authentication_failed`) closes that
Claude Code. The account then reads as ended, even though `claude auth
status` still says signed in, until its credentials are written again. The
holder scenario covers this. The resident still needs to check the account
again when such a turn ends, and to refuse a message at once while the
account is signed out (`signedOut` in the TypeScript sessions). Both belong
to 4.1b's shared session runs. The catalog probe gives Claude its settings as
a file, so a Claude Code installed as a `.cmd` script can list its models.

### Verification

| Platform | Holder scenario | `agents-claude`, Rust | `agents-claude`, TypeScript | Live Haiku keeper switch |
|---|---:|---:|---:|---|
| macOS | 1/1 | 9/9 | 8/8, 1 skipped | Passed. Claude Code 2.1.330 ran under a Seatbelt profile that denies the Keychain. |
| Linux x86-64, lokum | 1/1 | 9/9 | — | — |
| WSL2, Ubuntu 24.04 | 1/1 | 9/9 | — | Passed. Claude Code 2.1.330 linux-x64, checked against its manifest. |
| Native Windows x64 | 1/1 | 9/9 | — | — |

Linux and WSL used one static musl build compiled on the Mac. Windows used
an LLVM MinGW cross build. Lokum ran in a container limited to one CPU. The
live case ran with a dedicated test account's setup token and nothing else.
The token reached only the Claude process, as `CLAUDE_CODE_OAUTH_TOKEN`. The
case used a scratch home, Claude configuration and XDG folders, and dropped
every inherited variable. On WSL the token sat in the scratch folder with
mode 600 and was deleted with it. The live run also showed that Claude
Code 2.1.330 records a sent message's UUID as its transcript's user entry.
Steer receipts rely on that.

The complete home comparison follows, under "Claude conversation differential".

### Claude account and catalog differential

The differential runner can install the same labelled Claude stand-in on both
copies of a scratch home when `KUVO_CONFORMANCE_AREA=agents-claude`. The seed
has a previously saved Claude Console account in `agents/claude/console`.
The model picker reads the same model IDs, aliases, and account ID. The saved
account index and the native fixture in the Console directory compare unchanged.

The full inventory also compares unrelated startup state and records these
remaining differences.

| Difference | Owner or reason |
|---|---|
| Picker generation values and absent generations for accounts with no model catalog | The values are per-instance IDs. 4.1b owns reporting generations for signed-out accounts. Codex's, Grok's and Antigravity's accounts are registered (4.2, 4.3); 4.5 registers its own. |
| `agents/runtime/claude` | The TypeScript fixture installs its SDK symlink here. Rust speaks stream-json directly. |
| `agents/limits.json`, `agents/usage/`, `run/usage-attribution.json` | 5.4 owns limits, usage collection and Insights. |
| `agents/sessions/`, `run/agents.json`, `run/glance-source.json`, `run/lists/sessions.json` sequence | 4.1b owns resident session storage and its shared projections. |
| `run/agents/` and its `relay.json`, `box/marketplace/mcp-relay-v1.json`, engine defaults plugin and generated config folders | 4.1c owns agent and engine tool relay. Marketplace integration also uses 6.4. |
| `box/approval.json`, `run/fence/` | 6.1 owns permissions and sandbox policy and their files. |
| `artifacts/`, `library/` | 5.5 owns artifacts and Library backfill. |
| `bots/`, `run/bots-seen`, `wakes/`, `run/work/` | 5.1 owns bot, wake-up and work publishers. 4.1b supplies agent background state. |
| `run/github-sign-in`, `run/work-queue/` | 5.2 owns Work Queue setup and access. |
| `groups/` | 5.3 owns group chats. |
| Legacy arrays and maps in `run/link.json` | 2.1 owns the signed setup representation, 2.2 owns peer projections, and 7.3 owns the released compatibility fields. |
| `run/link.version` | 7.2 owns release/version projection. |
| `run/route/ssh` | 1.4 uses one private resident IPC endpoint. The TypeScript reference creates the old route socket directory. |
| `run/queues-scanned.json` | 3.2 owns OpenCode queue reconciliation with its stand-in. |
| `run/notices/` | 2.2 owns peer notices. 5.1 owns the resident scan that publishes notices from work. |

### Claude conversation differential

`protocol/conformance/differential/claude-conversation.mjs` writes a home with one Claude Code
session, the stand-in's script and a request sequence. Two turns run, one with a tool call and both
with usage. Then the sequence reads the transcript after each turn, the background list, and the
session's background bar. Give the runner `KUVO_DIFFERENTIAL_CLAUDE=<folder>/claude.json` with
`KUVO_CONFORMANCE_AREA=agents-claude`. A transcript read with `idles: n` waits for n ended turns.
The runner hides only per-run values: row times, the conversation's last-change times, and the
conversation ID Claude Code is given. It stops the holders each run leaves before it deletes the
home.

The comparison found three Claude differences, now fixed and covered by both-box cases:

- The session's background bar lacked `activity`, subagent titles and `asking`
  (`agents-claude-turns`, "a command it leaves running shows in the bar").
- A turn's context reading had no window until the turn's result said one. TS uses the window
  Claude Code reported for the model: when its models were listed, or as an earlier turn ended
  (`agents-claude`, "what Claude Code said a model holds as a turn ended counts for the next
  conversation on it").
- A session read keeps the listed window in `session.json`, as the bridge does.

It also found that a Rust resident handed its agents over on every stop, and each holder waited
15 minutes for a resident that wasn't coming. TS's bridge hands them over only when it makes way
(a release switch or a newer build). On SIGTERM, SIGINT or a closed stdin it stops every held
agent. Now the keeper's stop request says whether another resident comes: yes for a release
switch or a rollback, no when turned off or paused. The resident hands over only then; otherwise
`Directory::stop_all` asks each holder to stop. That's SIGTERM where there is one, and on any
system a `<id>.stop` request beside its record, which a Windows holder watches. Without a request,
a resident its keeper keeps comes back unless it's off or paused, and one no keeper keeps stops for
good. `agents-claude` "a box stopping for good stops the Claude Code it holds" covers both boxes:
the agent and its holder go, and the next start ends the cut-off turn as interrupted. The keeper
switch case still keeps the turn.

Besides the files in the table above, these differences remain:

| Difference | Owner or reason |
|---|---|
| Row IDs: TS mints ascending IDs, Rust derives them from the prompt ID | 4.1b owns the shared turn rows. |
| `time.origin` on every row, `time.order` on user rows | 4.1b owns the rows. 5.4 reads the origin for usage attribution. The order is `background::WorkOrder`. |
| Text parts: TS writes `{type, text}` and `time.streamed` on the step; Rust writes `state: null` and `time {created, streamed}` on the part | 4.1b owns the shared turn projection. |
| `<from-phone>` block and `metadata.kuvo.parts` on a prompt that isn't from the desktop link | 7.3 owns message decoration (see the engine coverage). |
| `session.json` `contextWindow` before a turn says one | TS keeps the listed window as a side effect: it reads the session before sending to check that the model takes pictures. Rust keeps it on a session read. Both answer the same window to clients. The send-time read goes with attachments (3.2, 7.3). |
| `agent.json` `snapshots` and the thread's `seen` | 4.6 owns staged Undo's file keeping and the handover's seen cursor (the open `todo` case). |
| `run/lists/sessions.json` `running`, `working` and `seq` at the stop | TS's list was last written while the second turn ran, before its writer caught up with the end. Rust's shows the ended turn. This is reference timing; 4.1b owns the list. |
| `run/agents/tmp/claude/catalog-settings.json` | Rust's model probe writes its settings there. TS passes them to the SDK. |
| `run/work/background.json` `engine` place | The engine's place is written by the engine watcher (5.1). Rust writes the coding agents' `bridge` place. |
| `run/work-queue/model.json`, `run/work/told.json` | 5.2 and 5.1. |

## Grok and Antigravity over ACP (4.3)

`kuvo_agents::acp` is one ACP client for every agent that speaks it, each a flavour of its own
(`acp/grok.rs`, `acp/antigravity.rs`; OpenCode is the third in 4.7). The reference ran one agent
process per conversation. Here a process carries several conversations, each one of its ACP
sessions, under one holder (`kind: grok|antigravity`, `turns` and `sessions` by ACP session).

- **Sharing.** Conversations whose launch matches share a process: the same mode, sign-in and
  compaction threshold, and for Antigravity the same program (`agy` or the earlier agent). The
  key is read before each turn without starting anything (`Flavour::launch_key`). A process
  that's outdated (a new program, a stop it can't go on from, an answer that never came) takes no
  new sessions and stops once nothing uses it. One that nothing has used for 15 minutes stops.
- **Opening sessions.** What a process says before `session/new` answers is kept for that session
  (at most 1024 updates) and handed to it in order. What a load replays is dropped. A process
  that ends fails each turn on it with its own words. A turn whose access ran out partway, after
  the first minute, carries on in a new process.
- **Wire.** It speaks over the shared `Rpc` (JSON-RPC 2 framing), not the `agent-client-protocol`
  crate. That crate's connection can't take a holder's replayed lines or the IDs an earlier
  resident sent. ACP's shapes are read into Kuvo's own types at the edge (`acp/wire.rs`).
  `Rpc::send` gives a request's ID before its answer, for the holder's turn note.
- **Light (4.8).** Listing accounts and models never starts Grok or `agy`. Grok's sign-in comes
  from `GROK_HOME/auth.json` or `XAI_API_KEY`. Its catalog is the one a turn's `session/new` last
  listed, kept per account under `run/agents/grok/catalogs`. Before any turn it offers one
  provisional "its default model", which picks no model. Antigravity reads its home's
  `kuvo-sign-in.json` and `kuvo-models.json`. Refresh doesn't start it, and its sign-in check
  runs only when you sign in.
- **No plan mode** (user, 11-25). Neither agent is offered one. A conversation saved in plan mode
  goes on in the normal mode, and its saved value stays on disk, unread. `Mode::read_only` is the
  box's own, for 4.6's reviews and side questions (Grok's `--permission-mode plan`,
  Antigravity's `plan`), never a mode anyone picks. The reference's case 21 and the plan halves
  of 22 and 23 are not ported.
- **Agent-started turns.** The resident takes one through `SessionContext::own_turns`. It runs at
  once when nothing runs, or after the turn under way when that turn is on the same agent (the
  conversation's `own`, before what waits in line), as `TurnKind::AgentStarted`, shown as
  "Grok carried on by itself." One not taken is turned away: the agent is told to cancel, and
  what it begins after 20 quiet seconds is offered again.
- **Antigravity's sign-in as it runs (Work Queue #5058).** Only `agy`'s own words asking for a
  sign-in (a line of its own, never a protocol message carrying them), or its refusing
  `authenticate`, say it wants one. Both boxes used to stop a turn whose tool output or diff held
  those words, and any command that called `$BROWSER` or wrote `$TMPDIR/url`, and marked the
  sign-in ended. No URL catcher is set for its sessions now: a command opens pages as it would
  anywhere. Its account is read at once (no 30 s keep), so an ended sign-in shows as it ends.
  agents-antigravity proves both triggers and the real request on both boxes.
- **Antigravity's thinking levels.** `agy` lists a `<model>-<level>` entry in
  `models.availableModels` for each level a model has, beside a `thought_level` option for the
  one it's on (`high` by default). Each model's levels are kept with it in `kuvo-models.json`
  (`efforts`, left out when it has none) and offered as its efforts. The one picked is set once,
  as a new conversation starts (`kuvoFresh`), never later: that would drop what it has cached.
- **Work Queue #992.** For an Antigravity account signed in before `agy` (Google's earlier agent
  and its `acp_token.json` in its home):
  - With `agy` installed, it's signed in only once `agy` takes that sign-in. Until then its row
    offers one Sign In, which first asks `agy` to use the earlier sign-in (`Takeover`, no page).
    Only if `agy` refuses does Google's page come, as for any sign-in.
  - Without `agy`, it runs on the earlier agent and says "Install agy, then sign in to move it
    there".
  - It never says "update".
  - Starting a sign-in without `agy` fails with its reason and the fix ("Antigravity needs Google's
    agy CLI on this computer. Install it in Settings › Accounts…"). The agents' sign-in route keeps
    every agent's reason (`refuse`). The reference's generic "couldn't be started" is in its
    `kuvo/sign-in/*` routes (6.1a), not ported yet.
  - agents-antigravity proves these with a stand-in token in a temp home. **Checked in the update
    rehearsal:** whether the real `agy` takes a real earlier token it didn't write.

### TypeScript scenarios

Numbers follow source order in [acp.test.ts](../../box/test/agents/acp.test.ts), 73 cases.

| Cases | Coverage and remaining owner |
|---|---|
| 1–2 | `acp::projection`: pictures, links, sound clips and unknown kinds' words; context and window. Unit tests for the projection; agents-grok's turn case on both boxes. |
| 3–6 | Reads that end only as the turn does (`Flavour::reads_unsaid`): unit `a_read_kuvo_did…`, agents-antigravity's read through Kuvo. 5 (in the sandbox) → 6.1. 6: Grok's reads stay as it says (its flavour doesn't settle them). |
| 7–8 | `acp::tools::kuvo_tool`: wrapped Kuvo tools, tool search, server-prefixed names; a call renamed later carries its new name on its next event. Titled names of Kuvo's own tools need its tool list (`KnownTools`), which the tool program's listing brings (6.4). |
| 9 | A subagent's session shows its row, named by its task (unit). Its own steps → 4.6. |
| 10–13 | Antigravity's questions (permission asks on `interaction_…` calls), declined words on its step; Grok's `x.ai/ask_user_question` (agents-grok, both boxes) and declined words as its answer; forms (`elicitation/create`) through `codex::elicitation_field`. |
| 14 | Agent-started turns: agents-grok, both boxes. |
| 15–20 | Asks: allow-once picked for Once and Always (Always is Kuvo's to keep); reject-once for No, the step declined; Approve All answered for you (agents-grok's ask case, agents-antigravity's yolo case). Carrying on after a refusal of your settings' (never after yours), at most three times a turn. |
| 21 | Not ported: no plan mode (user, 11-25). |
| 22–23 | Grok's mode in its command, a change starting another process; Antigravity's yolo or default by `session/set_config_option`, and a conversation to ask first that can't leave yolo doesn't start. Plan halves not ported. |
| 24–27 | Skills and your subagents as Grok plugins and Antigravity custom agents: not in the Rust box yet (no skills module in `kuvo_agents`) → 4.6 with subagents. |
| 28 | Stop: agents-grok, both boxes. |
| 29 | Closed while starting: `Shared::halt` and `shutdown` (the same as Codex's 11–14); no case yet. |
| 30 | Stop while it waits on you: an ask settled after Stop answers cancelled (`Settled::Asked { cancellable }`); no case yet. |
| 31–33 | Background tasks: 31 (a reported start wins) and 32 (busy keeps the process) in `thread.rs`; agents-grok shows them as at work. 33 (killed from outside: the conversation woken with what was lost) → 5.1, which owns waking a conversation; Rust only logs it. |
| 34–36 | Steps, edits with their change, one to-do list, cost as the conversation's total (unit tests; agents-grok's turn case). |
| 37–44, 46, 65–66 | The box's sandbox → 6.1. |
| 45, 47–64 | The computer's MCP servers through the relay: the relay's behaviour is 4.1c's (`kuvo_agents/tests/tool_relay.rs`). Here each session is given the relay's addresses and its own key, and drops them as it closes. |
| 67 | `agy` stopping as it signs in: its reason in a line (`stopped_words`), the traceback to the log. |
| 68 | Reading and writing through Kuvo with the sandbox off (agents-antigravity's read). |
| 69–72 | `/compact` exactly as typed with no instructions; Grok's threshold as a share of its window (`GROK_AUTO_COMPACT_THRESHOLD_PERCENT`); its own summaries as one row. In `thread.rs` and the projection; no conformance case yet. |
| 73 | Antigravity can't be asked to summarize (`compacts()` is Grok's only). |

[antigravity-agy.test.ts](../../box/test/agents/antigravity-agy.test.ts): signing in with Google's
code and the models listed then (agents-antigravity, both boxes); not installed (its reason
kept: Rust only, the reference's route says only "The sign-in couldn't continue"); an account
from before `agy` (#992 wording, Rust only, the reference still says "update"). A wrong code, someone else's models, sign-out, the version and Update use the
same code (`Antigravity::{verify_sign_in, saved_models, forget, program}`) and have no case yet.

Not ported yet: Antigravity's transcript follower for its subagents (its rows and sessions → 4.6).
Its other half, a prompt the transcript says is answered though ACP never said, is
`Flavour::record_answer`: the actor looks every second and ends the turn on two matching looks.

Size is counted in non-whitespace characters, without tests.

- `acp` and its modules are 1.37× `acp.ts`, `grok.ts` and `antigravity.ts`.
- They are 1.30× once the base also counts what the reference keeps elsewhere and `acp` does
  itself:
  - from `turn.ts`: `startStep`, `ensureStep`, `endStep`, `toolStart`, `toolRename`,
    `toolCalled`, `stopTools`, `hasTool`, `toolInput` and `toolStep` (the projection's steps and
    merged calls);
  - from `agent.ts`: `signOutWith`, `ContextWindows` and `model`;
  - from `kuvotools.ts`: `isKuvoTool` and `kuvoToolName` (`KnownTools`);
  - from `shared/agent-credentials.ts`: `grokCredential` and `grokHome` (`grok_secret`, which
    usage reads too).
- Forms are Codex's (`codex::elicitation_form`), not a copy.
- What it does beyond the reference: several conversations on one process, updates kept until
  `session/new` answers, and Grok's catalog for listing without starting it.

### Verification

| Platform | agents-grok, Rust | agents-grok, TypeScript | agents-antigravity, Rust | agents-antigravity, TypeScript |
|---|---:|---:|---:|---:|
| macOS | 8/8 | 6/6, 2 skipped (Rust-only) | 10/10 | 6/6, 4 skipped (#992, Rust-only) |
| Linux x86-64, lokum (musl) | 8/8 | — | 10/10 | — |
| WSL2, Ubuntu 24.04 (musl) | 8/8 | — | 10/10 | — |
| Native Windows x64 | 8/8 | — | 10/10 | — |

On native Windows the stand-in `agy` is `agy.CMD`. Antigravity's sign-in starts it as the
conversations' holder does (`Spawn::executable`). It first failed two sign-in cases there, which
started it by its bare path.

Live runs:

- **Passed (2026-11-26): live Antigravity turn (Gemini 4 Hydrogen).** `agents-antigravity-live` ran
  through the Rust box on macOS with `agy` 1.5.18 and read-only copies of the fresh sign-in files
  in a temp home (token untouched, no refresh, temp home deleted after). Gemini 4 Hydrogen replied
  `"OK"`, streamed `session.created`, `session.inbox.enqueued`, `session.inbox.delivered`,
  `session.execution.started`, `session.execution.succeeded` and `session.idle` to the app's feed,
  and ended cleanly in 7.0 s.
- **Pending: live Grok turn on its cheapest model.** Neither the Mac nor lokum has a sign-in to copy
  (no `auth.json`, no `XAI_API_KEY`).

Seen once on the Rust box (11-25, the Mac, under a busy test lane), passing on the rerun:
agents-codex "Stop during a summary" (no `turn/interrupt` sent), and agents-claude-turns "a plain
sentence keeps its words" (the stand-in Claude Code exited 127 before speaking).

## The engine areas on agent conversations (4.7g)

The `engine-*` conformance areas tested conversations on a stand-in engine. They now test a
coding agent's conversations (the scripted Grok of `acp.mjs`; `bench.mjs` with `agents: true`
gives each computer one, and the reference its bridge), so they run on both boxes once the
engine's place is gone. Cases that test only how OpenCode's server works are left out, each with
its reason. Rust's failures here are what 4.7d step 5 makes pass.

| Area | Reference | Rust | Left out |
|---|---|---|---|
| engine-delivery | 4/4 | 5/5 | none |
| engine-search | 4/4 | 4/4 | the engine's read counts; an engine whose list fails |
| engine-typed | 7/7 | 7/7 | see below |
| engine-asks | 6/6 | 5/6 | see below |
| engine-worktree | 7/7 | 7/7 | see below |
| engine-sessions | 46/46 (8 skipped) | 54/54 | see below |
| engine-live | runs only on Rust | 1/1, live | see below |

Notes on each area:

- **engine-delivery.** A draft waits on a computer only while its conversation's computer is
  away: an agent's conversation takes a message at once. So the take-back and Steer/Send Now
  cases run on two computers with the owner stopped. A draft to an agent's conversation no longer
  asks the engine whether it may go (`typed.rs`).
- **engine-search.** The cases seed agent conversations with their rows. The kept text is checked
  in its true order: what was said, the latest last, then the steps. (The old check that it starts
  with the latest sentence held only because the stand-in engine handed rows back newest first.)
  The Rust box searches the coding agents' conversations as it keeps them, and the engine's only
  while it runs (it isn't started for a search). One of OpenCode's older conversations not yet
  opened is read from OpenCode's database, read-only, while a search runs: never taken in, and
  OpenCode never started (agents-opencode-history, "search finds it before it's opened…").
- **engine-typed.** Added: a conversation kept with an Autopilot mark opens and takes a message as
  any other (Autopilot is gone from the app). Left out:
  - "two retries recover a draft that never reached the engine before restart" and "a retry
    waiting for the original draft leaves other requests responsive": both hold OpenCode's prompt
    before it takes it, and an agent's line is the box's own;
  - the explicit empty default and an unavailable engine catalog, since an agent's conversation
    always has its model;
  - the busy engine's uncertain answer.
- **engine-asks.** The asks are the agent's own: its permission requests and Grok's questions.
  Left out:
  - "OpenCode permission cards preserve the shared Always button words": OpenCode's save patterns
    and project-wide Always; an agent's Always is for its conversation, checked on its cards;
  - "an MCP form goes to the first conversation waiting on its server…": OpenCode's folder-wide
    MCP forms;
  - the engine's own reply refusal and a busy engine;
  - the raw `api/…/permission/…/reply` route, the engine passthrough's;
  - the child-question and child-archive parts: ACP agents have no child conversations.

  "A live permission read can expire an ask or discover a new local Block" is folded into the
  Block case. Archiving stops a conversation whose turn waits on an ask, and leaves a busy one
  running, as it did on the engine; a stopping turn's asks are withdrawn, so the agent hears each
  was cancelled and a second archive finds nothing to stop. An agent's
  asks count among what waits on you (`kuvo/waiting`, the asks line) through the agents' own
  list of waiting asks (`AgentSessionSource::waiting`).
- **engine-live.** A real model's question holds a queue through edits, delivery, a restart and
  Stop, now on the OpenCode agent with OpenCode Go, as the app starts it. It runs only on the Rust
  box: the reference starts an OpenCode model's conversation on its engine. On an agent's
  conversation OpenCode runs under its computer, so a restart ends its turn: the question no
  longer outlives one, and the restart part checks the saved draft and its delivery sent again.
  Left out: the engine's own inbox (`api/session/…/inbox`) beside the queue. Passed once on the
  Mac with a real OpenCode Go turn.
- **engine-worktree.** Left out: "an interrupted start removes an unused worktree…" and "a
  cancelled client leaves a worktree only if OpenCode created its conversation" (both cut
  OpenCode's start short), and the held-patch part of the finished-notice case. The reference's
  answer to an agent start has no `worktree` field and names the branch after the title, so the
  cases check the files and records. An agent's conversation is told its worktree among Kuvo
  Code's instructions for it before its first message, and its finished wake is kept in its notes
  (`Engine::edit_notes`, wherever a conversation is kept). A starter kept in Plan mode starts
  Build sessions, as Plan mode is gone.

### engine-sessions

The queue, its holds, Undo, receipts, the session list and its pages, now on a coding agent's
line. A conversation at work is one whose turn the scripted Grok holds open. The queue is read
as the app follows it, on its line (`…/queue/events`). The reference skips 8 cases, for three
findings:

- it doesn't mark a steer waiting in an agent's line as held, nor name the files on its queue
  rows (6 cases);
- it keeps a picture sent to an agent as a file on disk, where the Rust box hands it over (the
  parts vector, and the agent that takes pictures).

Rust passes every case. Where an agent's line differs from the engine's inbox:

- a saved queue that isn't paused goes on when the box starts, as the engine's start-up scan
  drains its own;
- while the box keeps a message of its own among what's queued (Undo puts one back), it hands
  each over in its order, and the agent's line starts only what's steered by itself;
- a turn the box stopped says so (`reason: "stopped"`): it holds the queue as any interruption
  does, unless the queue was resumed since, when what's next goes.

Kept on the engine:

- "a raw desktop prompt keeps inline attachments…" and "attachment expiry…": the raw `api/…`
  passthrough stays for released 0.7.x Macs.

A message a Stop held stays in a coding agent's line until it's steered: the box tells the line
what it holds (`inboxHeld` in `agent.json`), and the line starts none of them meanwhile. One
steered while its turn stops goes once that turn has ended. An agent's turn says on its line what it does as that changes (it reasons, writes, calls a
tool), in the engine's words, so a bot's conversation shows it thinking after a stretch of
reasoning, as the engine's did. An agent's transcript pages are shown as the engine's were: each step in words and its
summaries titled (`Engine::shown_rows`). The single-row read of the step-words case is left out:
a coding agent's conversation has no route for one message, and the app reads none.

The old "a standalone summary keeps a read conversation read while actual replies stay
unread" case is not yet ported. The resident now keeps read marks for coding-agent
conversations, including subagents, and serves `kuvo/sessions/read` for all conversations
or one project's. The process scenarios in `kuvo-box/tests/peers.rs` check persisted
subagent reads (including old OpenCode conversations), their publication to another
computer, and the project and all-computer read scopes for sessions, bots and group chats.
They do not exercise the standalone summary's effect on read state.

Covered elsewhere: "a session reports the latest measured step until a summary supersedes it"
(agents-grok "a turn: … how full its context is"), and "the next queued prompt waits for the
engine's previous turn to settle" (now "the next queued message waits for the agent's turn to
end").

Left out, as only OpenCode's server works that way:

- **OpenCode's handoff confirmation**, where its prompt was held, refused or unconfirmed:
  - "Send Now keeps the waiting payload until OpenCode confirms the exact message" (what holds
    for agents is now "Send Now on a stopped queue hands its agent the saved message…");
  - "Edit protects a queued handoff until OpenCode replies and confirms the inbox";
  - "Edit requires the exact message lookup after a refused queued handoff";
  - "a native Send Now keeps settling the handoff after the client waits thirty seconds";
  - "a delivered message leaves the displayed queue while its handoff backup survives";
  - "Send Now recovers a confirmed message after the queue index fails to save";
  - "Stop records messages on their way while it waits for a send in flight";
  - "Stop holds a named send before its composed attachment reaches OpenCode";
  - the "before acceptance" and "in the inbox" stages of "the same desktop send recovers a reply
    lost …".
- **OpenCode's inbox faults:**
  - "Edit recovers an inbox draft after the inbox read fails" and "…after the transcript read
    fails";
  - "Edit refuses an inbox draft when delivery wins and the exact lookup fails";
  - the refused-removal part of "Edit distinguishes an already delivered message…" (now "Edit
    says a message already delivered isn't waiting");
  - the unreadable-inbox parts of "queue reads keep the last complete inbox…" (now "the queue
    line follows its agent's line…");
  - "a limit reset waits for an unfinished removal before advancing the queue";
  - "Stop only holds the messages still in the inbox after changing delivery".
- **What OpenCode's own clients and server do:**
  - "an external Stop holds the queue unless the conversation started again";
  - "a quick Resume supersedes the external Stop before its delayed hold";
  - "an idle inbox arrival advances after the grace period unless paused";
  - "a failed turn drops its waiting summary and a failed summary lets the queue advance"
    (OpenCode's summary as an inbox item);
  - "a process exit releases its queue live and again after a resident restart";
  - "queue recovery leaves an unknown turn alone and resumes an open turn on a replacement
    engine";
  - "a timed usage limit retries sending the first waiting message at reset" (an agent's limit
    says only words; one that says when is "a usage limit that says when it resets shows the
    time…").
- **The engine's start-up queue scan** (`run/queues-scanned.json`): "a restart beside the same
  engine scans its queues and preserves an explicit stop", and the scan part of the limit case
  (now "a usage limit stops the queue until Resume, which a restart keeps").
- **The engine's list and its reads:**
  - "a session list saved before Needs you is read while OpenCode catches up";
  - "a subagent changes only its own row and the parent whose list was reordered" (OpenCode's
    subagent events; ACP agents have none);
  - "the first inventory never publishes a conversation deleted while its page was held";
  - "an earlier session read cannot bring back an old name or undo a pin or deletion";
  - the "pending engine" snapshot of the list cursors case;
  - the read counts of "a project file change refiles the saved inventory…";
  - the removed worktree read from OpenCode's own database (now "linked worktrees and their
    subfolders are filed under their project").
- **Other engine-only parts:**
  - "a raw session patch waits for the conversation's resident writer" (the passthrough);
  - "Delete with an earlier revision refuses a session that vanishes during the request" (now a
    stale revision);
  - the held and failed writes of the note-writing case;
  - OpenCode's own archive time in the actions case;
  - the engine's refusal and slow lookup in the send and Add cases;
  - the summary's live-line part.
- **Engine-only by nature:** the running steps of the words fixture (a step still running when its
  turn ended is cut short on an agent).

### engine-models

Cases 1–2 (stars and speeds) don't touch conversations and run as they were. The others test
OpenCode's model catalog as its server served it. What the app still shows for OpenCode moves to
the OpenCode agent's catalog (the pinned OpenCode, with a stand-in for deterministic runs), and
never starts OpenCode just to list models. What is only the engine's plumbing is left out.

| Case | What the user sees | Outcome | Reason |
|---|---|---|---|
| the model picker offers models that run and chooses a supported starting model | OpenCode's runnable models, retiring ones, efforts, Free, the starting model | moved | shown for OpenCode's models; the engine-conversation note goes, as OpenCode's conversations are an agent's |
| the picker distinguishes free access from zero pricing and supplies an unnamed provider’s id | the Free label; a provider named by its id; "Choose a Model" when none runs | moved | shown in the picker |
| the picker falls back from a signed-out default and says none when nothing runs | the starting model; none when nothing runs | moved | shown in the picker |
| catalog reads are reused until a credential change publishes the new picker | a key added shows its models without a restart | moved | Settings › Accounts and the picker; the engine-bot note goes, as those bots run on the agent |
| the engine's catalog distinguishes a working model, an account key and no default | "Example needs an OpenAI key…", Add Key, the plan hint | moved | the composer's refusal and action |
| only known folders use a project’s models, and session readiness uses its own folder | a project's own models in its pickers | moved | shown per project and worktree |
| session readiness retries a default the engine could not answer | nothing | left out | the engine's transient default |
| an unloaded model catalog leaves session readiness and the picker start unknown | no refusal before the list is known | covered | agents-opencode "where OpenCode never ran, the picker offers it as an agent not yet listed, and nothing starts it" |
| session readiness distinguishes sign-in, project credentials, and a model turned off | each provider's refusal words (key, sign-in, plan, gone) | moved | the composer's refusal and action |
| a model removed from a catalog keeps the name the box last knew | "Model One is no longer available" | moved | the composer's refusal |
| a model missing from a signed-in provider is marked gone while later models remain available | "… is no longer among Anthropic’s models" | moved | the composer's refusal |
| provider refresh holds folders with active work and settles them after the work ends | Refresh Models brings new models | moved | the Settings action; holding busy folders on the engine's server goes |
| a replacement engine clears an older pending provider refresh without closing a folder | nothing | left out | the engine's server restarting |
| the picker settles a folder that finishes before its deferred GitLab refresh is saved | nothing | left out | the engine's folders closing |
| overlapping picker refreshes share the release of a quiet folder and keep the busy one | nothing | left out | the engine's folders closing |
| an engine-wide refresh checks new work and locations reopened while it closes them | nothing | left out | the engine's folders closing |
| provider refresh refuses unavailable catalogs and engines without closing a folder | "refreshes by itself", "isn't on this computer" | moved | the Settings action's refusals; the engine's folders go |

Counts: 11 moved, 1 covered, 5 left out. The moved cases are the area agents-opencode-models (8
cases on the pinned OpenCode: the reference 8/8, Rust 0/8 until 4.7d step 5 gives the OpenCode
agent's catalog what the engine's showed). Cases 1–2 run as they were.

## OpenCode's older conversations and bots (4.7d)

Conversations made on the engine before OpenCode was a coding agent here, and bots on OpenCode's
models, move to the OpenCode agent. The engine's place (`Place::Engine`, its start triggers and
feed) is removed; the `api/…` passthrough stays only for released 0.7 Macs
([engine coverage](rust-engine-coverage.md)).

- **Listed without OpenCode.** `acp/opencode_history.rs` reads OpenCode's database read-only
  (`session_v2`) into the agents' inventory, each row as OpenCode's server gave it
  (`Session.Info`), marked as the OpenCode agent's. A row the engine also lists shows once.
- **Read on first open.** The first read or change takes the conversation into the agents' store
  from `opencode session export <id> --standalone`. Its rows are byte for byte the ones OpenCode's
  server answered (checked on 2.2.6), so the app draws them as before. The rows are counted
  against OpenCode's database first. `--standalone` keeps the export on its own server, never
  OpenCode's background service, so nothing stays running. Nothing in OpenCode's database is
  changed by Kuvo.
- **Continued.** It keeps its `ses_…` ID, also its ACP session (`acpSession`), so its next turn
  resumes it (`session/resume`) with all its earlier turns.
- **Bots.** A bot's conversation on any model with a provider is made with the coding agents
  (`kit::runs_on_agents`). Editing a bot still uses the agents-only check until the engine goes.
- **Older records' provider names.** `claude`, `codex` and `grok` (with an `@account`) are the
  agents' own, never OpenCode's (`Provider::of_model`); their state stays under the name it was
  kept under. 4.7b had sent them to OpenCode (found by 5.4 in Insights).

| Case | Both boxes | Notes |
|---|---|---|
| agents-opencode-history: it's listed with its title, and listing starts no OpenCode | yes | Rust also: no OpenCode process, no engine record |
| agents-opencode-history: it opens with its whole transcript | yes | same rows and IDs as the reference made |
| agents-opencode-history: it goes on with a turn that has all that came before | yes | the model hears the earlier turns |
| bots-opencode (Mac, machine): a bot made from a template on one of its models waits | yes | from `bots.json` |
| bots-opencode (Mac, machine): it's told who it is and where it runs, its conversation marked as its | yes | from `bots.json`; Rust: on the agent |

| Platform | agents-opencode-history | bots-opencode | terminals |
|---|---|---|---|
| macOS | 3/3 both boxes | 4/4 both boxes | 7/7 both boxes |
| WSL2 (static musl, OpenCode 2.2.6) | 3/3 both boxes | 4/4 both boxes | 7/7 both boxes |
| Native Windows | — (the reference makes the home) | 4/4 Rust | 7/7 Rust |

Also native Windows: agents-opencode 14/14. Measured on the Mac (debug build, a home holding a
copy of this Mac's OpenCode database, 446 conversations listed): after the app's opening requests
one process, the box, 172 MB, and no OpenCode; after opening one older conversation (its export
ran and ended) still one process, 153 MB. 4.7b's main had 2 processes and 805–915 MB.

Verified on the Mac: both areas on both boxes; bots 36/36, agents-opencode 14/14 and
engine-sessions 81/81 on Rust; `agents-opencode-live` passed with a real OpenCode Go turn (its
location is now asked again while the new conversation isn't listed yet, as the app does: the
first run met that 503 before any turn). The reference makes the older home, so these run where it runs
(Mac and Linux).

Left: removing an older conversation lists it again from OpenCode's database (it needs a
"forgotten" mark); a database from before `session_v2` isn't listed; the engine's place.

## The box's own terminals (4.7c)

The app's terminals were OpenCode's: `api/pty` passed to its server, so opening one started
OpenCode. They are the box's own now, at the same paths, answers and socket frames, so the app is
unchanged. `kuvo_os::pty` opens a pseudo-terminal (`posix_openpt` on Unix, a ConPTY on Windows)
and starts the program in it through the shared `Spawn`, owned as any child: its group on Unix,
its job on Windows. `kuvo_services::terminals` serves `api/pty` (made, listed, read, resized,
renamed, removed) and the `api/pty/:id/connect` socket.

- **As OpenCode answers.** Measured on the pinned 2.2.6: `{location, data}` answers, `pty_` IDs,
  `Terminal <last 4>` titles, `-l` added for a POSIX shell, `exited` with its code kept until
  removed, `204` on removal and `PtyNotFoundError` after. The socket sends what was printed since
  `?cursor=` (none for `-1`; `0` when it isn't a number), then a binary note
  `\0{"cursor":n}`, then output as text. OpenCode counts in UTF-16 units and keeps the last 2 MiB,
  sent again in 64 KiB pieces; so does the box. The shell exiting closes sockets `1000`; a socket
  opened after that is closed `4404 session exited`; a client's close code comes back to it.
- **Light.** Nothing runs for terminals until one is made. Each running terminal is one task; on
  Unix its output is read without a thread (the controller registered with the runtime), on
  Windows one thread reads the ConPTY's pipe. Removing one hangs up on its programs, then stops
  them; nothing is left (the case checks its shell is gone).
- **Its shell's environment** is the box's own, without `KUVO_*`, `OPENCODE_*` and `BUN_*`, with
  `TERM=xterm-256color`. OpenCode's terminals had OpenCode's: its server password and Kuvo's
  folders as `XDG_*` homes. The case checks no password reaches the shell.
- **The engine's terminal socket proxy is gone** (`proxy::socket`), and the engine no longer stays
  up for a terminal (its busy check asked `api/pty`).

### Cases

| Case (terminals) | Both boxes | Notes |
|---|---|---|
| A terminal is the computer's shell in the folder asked for, listed for that folder only | yes | |
| What's typed reaches it, as text or binary, at the size it's drawn at, and what it prints comes back | yes | Rust also: no password in its shell |
| A socket opened again takes up where its cursor says, and its note says where the output got to | yes | |
| Its shell exiting closes its sockets; it's kept, with its code, until removed | yes | |
| A terminal removed while its socket is open closes it | yes | its shell is gone after |
| A long burst is kept as OpenCode keeps it: its last 2 MiB, sent again in 64 KiB pieces | yes | Windows' console repaints the burst, so only the pieces are checked there |
| A terminal's socket is refused without serve's password, only for a terminal and a known route version | yes | statuses compared; the reason words are each server's |

`box/test/pty-socket.test.ts` (3 scenarios) maps onto the first, second and last cases; its
stand-in engine is gone with the engine's part in terminals. `kuvo_os` has three pty tests (the
program's console and size, typing and resizing, the exit code) and `kuvo_services` five
(cursor units, the 2 MiB window, characters split across reads, the shell's environment, IDs).

### Differences from OpenCode's terminals

| Difference | Why |
|---|---|
| The shell doesn't get OpenCode's environment (its password, Kuvo's folders as `XDG_*` homes) | A user's shell shouldn't hold a server password or read its settings from Kuvo's folders. |
| A folder that isn't there starts the shell in the home folder (OpenCode's shell failed to start there) | `cwd` still says the folder asked for. |
| A terminal is read, changed and removed by its ID from any folder (OpenCode looked in the request's folder) | IDs are unique; the app always names the folder it made it in. |
| Refusals say `401 Unauthorized` and so on, where the reference says `401 Refused` | Clients read the status only. |
| Terminals end when the box restarts or updates | OpenCode's ended with the engine too; the reference held an engine switch while one ran (`engine-swap.ts`). |

### Verification

| Platform | terminals, Rust | terminals, TypeScript |
|---|---:|---:|
| macOS | 7/7 | 7/7 (on the pinned OpenCode) |
| WSL2, Ubuntu (static musl) | 7/7 | — |
| Native Windows x64 (ConPTY, Git Bash) | 7/7 | — |

Also on the Mac, Rust: engine-sessions 81/81.

## OpenCode as a coding agent (4.7b)

New conversations on OpenCode's models run on the OpenCode agent: the pinned binary's own server,
`opencode serve` (`kuvo_agents::opencode`: `server.rs` its one process, `thread.rs` a conversation,
`events.rs` its events as the conversation's). It was first a flavour of the shared ACP client;
the user moved it to the server on 11-26 (one process instead of two, native steering). One server
carries every OpenCode conversation, sign-in and model list on the computer and stops when it's
been idle; who uses it is counted in one place (`server::Use`). Existing
conversations stay on the engine until 4.7d. The reference runs them all on its engine, so the
`agents-opencode` cases assert only what the app reads, on the pinned OpenCode with a labelled
stand-in model (`opencode-model.mjs`).

- **Where a conversation starts.** A model whose provider isn't a coding agent's is OpenCode's
  (`Provider::of_model`): its agent account is `opencode-agent`, since `opencode` is Zen's
  provider. It starts on the agent where the box runs the coding agents and the pinned OpenCode
  is on the computer (`launch::agent_here`), else on the engine, which still serves its
  conversations.
- **What the agent is given.** Ask First on the tools Kuvo asks about (`OPENCODE_CONFIG_CONTENT`,
  so the box's own rules decide). Kuvo's tools are one of its MCP servers, through the relay's
  shared key, naming the calling conversation by its session ID (a conversation's session has the
  conversation's ID). Kuvo's instructions go in the session's `kuvo` instructions entry. The computer's MCP servers are read by
  the box from the settings files (`tool_relay/settings_servers.rs`), never by asking OpenCode.
- **Picker and accounts without starting it.** `models/kept.rs` keeps one compact list in
  `run/engine/catalog.json`, best first:
  1. OpenCode's own answers, whenever it runs;
  2. the models its agent offered a conversation (`run/agents/opencode/catalogs`);
  3. on a computer where it ran before, a list made once from its database: the providers you're
     signed in to and Zen's free models, only those that chat with tools and aren't retired or
     early. The 13 MB catalog is read once, keeping only the fields used.

  Where it never ran, the picker offers "OpenCode (its default model)" like an agent not set up;
  choosing it, a sign-in or Refresh starts it. `api/integration` answers from the same list.
- **Asks.** `kuvo/sessions/:id/asks` lists and answers an agent conversation's asks through the
  agents (`asks::Target::Agents`), for all six agents, worded as `session-asks.ts` words them.
  Always says "in this conversation". A case per agent kind failed on main's Rust box with "The
  engine isn't running."
- **Kuvo's tools and wake-ups.** A tool's caller is found through the agents first
  (`BotEngine::session_found`), so an agent conversation's tools work without the engine. Its
  wake-ups are kept as an agent's (`via`, `KUVO_WAKE_VIA`), and the app's wake-up route finds it
  without starting the engine. Cases in agents-opencode and agents-grok failed on the old code.
- **Usage counted once.** OpenCode keeps its turns in its database, which usage reads, so its
  agent's transcripts aren't counted again (`insights.rs`). The case failed on the old code (two
  calls, 220 tokens, against the reference's one call and 110).
- **Title and tokens.** OpenCode titles its own sessions. A title belongs to the conversation,
  not the turn: the one server's `session.renamed` gives it to a conversation still without one
  whenever it comes, turn or no turn (`opencode/titles.rs`). As a turn ends, the title is also
  read from OpenCode's session, in case the event went unheard (placeholders aside). On native
  Windows the title came after the turn's end; the turn's listener had stopped, so it was dropped.
  The late-title case failed on the old code. A turn's tokens are what its steps said they
  used (`session.step.ended`), not how full the context is.
- **Light.** The app opened with no OpenCode conversation starts no OpenCode. Measured on debug
  builds, on a home holding a copy of this Mac's OpenCode database, after the app's opening
  requests (picker, conversation lists, accounts, feeds):

  | Box | Processes | RSS |
  |---|---:|---:|
  | main (`01bf21c8e`) | 2: the box, `opencode serve` | 805–915 MB (box 180, OpenCode 650–750) |
  | this branch, first open (list made from disk) | 1 | 210 MB |
  | this branch, opened again (list kept) | 1 | 139 MB |

  With an empty database the branch's box is 88 MB and main's 93 MB plus a 356 MB OpenCode.

### Cases

| Case (agents-opencode) | Both boxes | Notes |
|---|---|---|
| A new conversation's turn streams its words | yes | |
| A command it asks to run waits on the app's asks; Allow Once runs it | yes | |
| Its question is the app's card; the answer chosen there is what it hears | yes | elicitation form → own question |
| Stop ends the turn where it is, and the next message is answered | yes | |
| A message sent while it works reaches it before it's done | yes | see the differences |
| Another model picked goes with its next turn, with its effort | yes | |
| A picture sent goes to the model as a picture | yes | |
| /compact summarizes the conversation with its model, and it goes on after | yes | |
| A subagent it starts runs, and its work shows on its step | yes | its own steps → 4.6 |
| Its wake-ups are its own: set by its tools or from the app, and Wake Up Now reaches it | yes | |
| Its usage is counted once | yes | |
| It's titled as OpenCode titles it, and its turn's tokens are what the model said | yes | |
| A title OpenCode gives after its turn ended is the conversation's | yes | the stand-in holds the title until the turn is over |
| Where OpenCode never ran, the picker offers it as an agent not yet listed | Rust only | the reference starts OpenCode to list |
| Once a conversation ran, the picker and its accounts list what OpenCode offered it | Rust only | as above |

`agents-opencode-live`: one real OpenCode Go turn (DeepSeek V4.1 Flash) on the agent, in a temp home
with only a non-renewing key copied in. New app-asks cases in agents-grok, agents-codex,
agents-claude-turns and agents-antigravity, and a wake-ups case in agents-grok, run on both
boxes.

### Differences from the engine path

| Difference | Why |
|---|---|
| A letter steers in at OpenCode's next step instead of stopping the step it's on | Native steering on its server, as on the engine (the ACP path stopped and resumed). Its case asks for the letter at the next step, the step it was on kept. |
| The rows are the agents' (`{type, content}`), with their ids, step times and no `finish` | Every agent conversation's shape (4.1b); the app reads both. |
| The conversation's total tokens leave out OpenCode's title request | Its steps' tokens are the turn's; the engine's session total adds its title model's call. Usage (insights) counts both alike. |
| No `model.variant: "default"` and no per-row `cost` | The engine's own fields; a turn's cost is the conversation's (`TurnEvent::Cost`). |
| Efforts are absent for models in a list made from disk or from the agent | Only OpenCode's own answers have them; refreshed whenever it runs. After 4.7d it never runs for the picker, so 4.7d needs another source (the agent's `effort` option as each model is used). |
| A subagent's asks aren't listed | Agents' subagents are 4.6's. |
| A read-only run is refused; Plan goes in the normal mode | No Plan mode (user, 11-25); read-only runs are 4.6's. |
| Settings › Accounts and its sign-ins, for OpenCode's providers and the coding agents | `kuvo/accounts/catalog` (advertised, `accounts.catalog`), `kuvo/sign-in/accounts`, `methods`, `start`, `status`, `action` and `return` (`kuvo_work` `queue/github/`: `sign_in.rs`, `providers.rs`, `account_facts.rs`, `returns.rs`), held to `protocol/vectors/sign-in.json` (`methods`, `codes`, `failures`, `accounts`, `states`) and `agents-opencode-models`' Accounts case on both boxes. OpenCode's providers sign in on its one server, started for it; Accounts discovers their list live on demand, starting the server if stopped; a model cache's inferred or stale accounts never stand in for discovery. A slow discovery leaves the provider rows out with `engineDown.reason: providersReading`; a failure leaves them out with its message. The picker still reads its own kept lists without starting OpenCode. A coding agent's (`agents=1`) goes to the agents' own `kuvo/agents/api/integration/…`. A client elsewhere pastes the address its page returns to (`pasteAddress`, `run/sign-in-returns`) or comes back to the box (`returnToBox`). Not ported: the box's record of an OpenCode sign-in that ended (`run/ended-sign-ins.json`, written as a turn is refused with it): its accounts never say "Sign-in ended" until it is. |
| Opening a picker never starts OpenCode | Every picker asks `refresh=1` as it opens: it's read live only while OpenCode runs, else from the kept list. The reference started its engine for it. |
| A gone model is known once OpenCode next runs | After a restart the box starts nothing for its list, so its kept list stands until OpenCode runs again (its case runs a turn first). |
| A provider refresh is held by OpenCode's own work in a project (a command it runs, a question), not by a terminal | The app's terminals are the box's own (4.7c) and closing an OpenCode project leaves them be; `engine-models`' case holds it with a running command, on both boxes. |
| Stopped for good, the box stops OpenCode's server; on an update it goes on for the next box, which takes it up at once | Its server isn't one of the agents' holders; a box after one that was killed takes it up and lets it idle out. The live case checks nothing is left running. |
| Custom subagents' settings (`agents`) are the whole server's | Kuvo keeps a setup-wide library and OpenCode receives its normalized projection when the server starts. A changed library restarts the server only while nothing uses it (`server::starts_again`), otherwise the active turn goes on. The conformance case in `agents-opencode.test.mjs` checks the native list after a library addition and deletion. |
| A turn under way goes on through an update on the server, outside the agents' holders | The box making way leaves its turns under way in `run/agents/opencode/turns.json` (`opencode/carried.rs`, reported through `Adoption::carried_turns`); the next takes each up on the same server: what OpenCode has of it so far (its message rows) is told again from its start and written over the earlier box's rows, then heard on from its event stream; what it was asking (`/permission`, `/form`) is asked again, the same asks. One the next box doesn't go on with is interrupted there. `agents-opencode-updates` (Rust to Rust): mid-command, and waiting on its ask. |
| Bots on OpenCode's models still get engine conversations | They move to the agent with existing conversations in 4.7d, which rewrites the four `bots` cases that make one on the pinned OpenCode. |

### API-key provider lifecycle

- The frozen reference's `box/test/sign-in.test.ts` (account facts, sign-in actions) and
  `box/test/models-offered.test.ts` / `box/bridge-tests/session-models.test.js` (picker and
  readiness) map to the sign-in vectors, `settings`, `engine-models` and
  `agents-opencode-models` cases above. `agents-opencode-providers` adds the whole lifecycle
  through the same public routes on both boxes: a scratch models.dev catalog of 300 unseen
  providers, adding a fake key for one, picking its model, sending a conversation to the pinned
  OpenCode server with a loopback model that requires that key, and disconnecting.
- Rust also tests the next picker read without credential events, an earlier picker read
  completing after a change, a successful disconnect with a refused catalog read, a connected
  provider still loading, and a confirmed empty catalog (including after the server stops and
  with non-model integrations connected). The frozen reference treats every empty catalog as
  unknown and relies on credential events to invalidate prior reads; the Rust-only regression
  cases deliberately differ. The complete provider flow remains shared.
- OpenCode's key endpoint owns the credential in its SQLite store; this work does not move it
  into the vault. The case verifies the key is not returned in the catalog or copied into Kuvo's
  settings/model cache. No external key or account is used.

### Differential runs

- **Seed against real.** On a temp home holding a copy of this Mac's OpenCode database, the
  picker's list made from disk (OpenCode not started) against OpenCode's own answers (`refresh=1`
  starts it): 41 models each, no difference.
- **One conversation, both boxes.** The same requests (start, send, location, rows, the
  conversation, asks, the active list, the picker) on copies of one home with the pinned
  OpenCode and the stand-in. It found the missing title, the tokens (110 input and 0 output for
  100 and 10), usage counted twice, and the tools' and wake-ups' gap, all fixed above. Left:
  - the place and row shape in the table above;
  - `got` (the reference starts in the postponed Auto mode and says it got Ask First; Rust never
    starts in it);
  - the send answer's `data` (Rust answers `{}`; the app reads only the status,
    `kuvo_box/src/client.rs:500`);
  - efforts in the picker.

  Home files: Rust writes the agent's (`agents/sessions/<id>`, `run/agents/opencode`, the kept
  list); the reference writes OpenCode's server record and plugin.

### Size

Non-test characters without indentation, against main (`01bf21c8e`):

- **This row's Rust: 37.2k.** The flavour is 10.2k. The kept model list is 11.5k (`kept.rs`, and
  its use in `models.rs` and `proxy.rs`): Rust only, since the reference starts OpenCode instead.
  The settings servers are 2.4k, the asks' agents target 3.2k, and the rest is wiring.
- **Base:** `agents/agents/grok.ts` (the sibling flavour, 19.3k) and `agents/servers.ts` (7.8k), 27.0k.
- **Ratio:** 0.95× without the kept list, 1.38× with it.

### Verification

| Platform | agents-opencode, Rust | agents-opencode, TypeScript | agents-grok, agents-antigravity, agents (Rust) |
|---|---:|---:|---:|
| macOS | 14/14 | 12/12, 2 skipped (Rust-only) | 10/10, 11/11, 12/12 |
| Linux x86-64, lokum (musl, 1 CPU, 1 GB) | 14/14 | — | 10/10, 11/11, 12/12 |
| WSL2, Ubuntu 24.04 (musl) | 14/14 | — | 10/10, 11/11, 12/12 |
| Native Windows x64 | 14/14 | — | 10/10, 11/11, 12/12 |

Each platform ran the pinned OpenCode of its own (2.2.6, from the engine pin). `agents-opencode-live`
passed once on the Mac with a real OpenCode Go turn. Also on the Mac, Rust: engine-sessions 81/81,
engine-models 19/19, engine-asks 9/9, agents-codex 100/100, agents-claude 20/20,
agents-claude-turns 59 and 1 todo (4.6), bots 40/40, usage 53/54 (1 skipped), agent-tools 3/3.
`work-elsewhere` fails one case ("a lead on another computer lists, stops…", the "asks first for
now" wording) on main's Rust box too.

The slower runners found two races in the cases, both fixed:

- A message sent while a stopped turn was still ending waited in line, as it should. The Stop
  case now sends once the turn has ended.
- A conversation just made wasn't on the list yet: its location answers 503 until it is, and the
  app asks again. The cases ask again too.

## Codex (4.2)

`kuvo_agents::codex` runs your own `codex` through its app-server
(`codex app-server`, bare JSON-RPC on its pipes). One app-server serves all
of an account's conversations, each one of its threads, under a holder
(`kind: codex`, `key: ""`, the turns under way by Codex thread). It starts
when first needed, initializes once, and stops after fifteen minutes with
nothing on it. When the summary setting or the sign-in it started with
changed, it starts again once nothing uses it. The factory is registered in
the resident and takes its `ToolRelay`: each turn gives the thread Kuvo
Code's tools and the computer's servers, and a closed thread drops them.
The sandbox's own app-servers (one per session, and your account's) are
6.1's; until then every Codex runs outside it, as the reference does with the
sandbox off.

[agents-codex](../../protocol/conformance/agents-codex.test.mjs) runs a
scripted app-server ([codex.mjs](../../protocol/conformance/codex.mjs)) under
both boxes: account, sign-in and models, and turns. A Rust-only case
switches the keeper's release while a turn waits on an approval. The next
resident takes up the same held app-server (same holder and child,
initialized once), asks again under the same ID, and its answer reaches
Codex once.

Shared changes: the JSON-RPC connection says each message's holder line
(`Incoming::*::sequence`), and can note, prepare and unpin
(`Rpc::{note, prepare, unpin, seen, is_closed}`). `TurnInput::permissions`
now follows the reference's `approvesAll`: Approve All only while no rule of
the session's or the agent's holds anything back, Blocks are known and stop
nothing, and it isn't Plan or Auto outside the sandbox
(`Policy::approves_all`). The instructions note and picture helpers moved
from `claude/` to the crate. `tool_relay::unproxied_loopback` keeps the
relay's loopback addresses off any proxy an agent is given (`NO_PROXY`,
`no_proxy`); Codex and Claude Code launch with it. The agent fixture's
resident-replacement cases now switch releases through the keeper, as an
update does. A separate case turns the keeper off and checks that the held
agents stop and the next resident closes their turn.

Stop on what a conversation left running is served for every agent: `DELETE
kuvo/agents/api/session/:id/background` stops each command its agent left
running through `Background::stop`. The work's `end_background` (5.1c-7) asks
the agents first (`AgentSessionSource::stop_background`), then the engine. Its
callers still look a conversation up in the engine only, so a coding agent's
conversation reaches it once 5.1 counts those conversations as someone's work.
Both boxes pass for Codex (agents-codex) and Claude Code (agents-claude-turns).

### Listing models

With no list kept and no usable `models_cache.json`, the first ask for a
signed-in account starts the app-server, lists with `model/list` and keeps the
list; it then stops when idle, as any other. Asks made while it starts share
that one start. If it fails, the account is `unavailable` in the picker, as in
the reference, and a later ask tries again.

Deliberate difference, to cost nothing while idle: the app sends `refresh=1`
each time a model picker opens (no button asks for a new list), and the
reference then starts its app-server and removes Codex's `models_cache.json`.
Rust lists afresh only where an app-server already runs, otherwise answers from
the kept list or Codex's cache, and never removes that cache. agents-codex
covers both boxes' first list; Rust only for a Codex that won't start (the
reference also starts one to read the account) and for what opening a picker
leaves alone.

Seen once (11-26, Mac under load): agents-codex "Stop on a session someone
started ends its turn and what it left running" on the TypeScript box timed out
waiting for Codex to be told to end what it left running; it passed rerun.

### TypeScript scenarios

Numbers follow source order in [codex.test.ts](../../box/test/agents/codex.test.ts): its 121
`test`s. Its two `test.each` tables are the named rows after them.

| Cases | Coverage and remaining owner |
|---|---|
| 1 | Ported to agents-codex on both boxes, with and without the resident starting again: a steer whose acknowledgement is lost is found in the thread's history by its client ID, shown once, never sent again, and not carried into the next message. |
| 2 | Unit test `a_model_at_its_own_limit_waits_alone`. |
| 3 | 4.6 (spawned agents). |
| 4–10 | `codex::terminals` keeps what Codex left running in the background model. It's listed as each turn ends, before the end is said, and again every 30 s while any runs. A terminal with a command shows in the bar with what it printed, a terminal without one is a task, and a failed first list is the task `unknown:<thread>`. The app-server stays busy for them, and its holder notes `backgroundSessions`. Ported to agents-codex on both boxes: 4 (in the bar with its output); 5–7 (a failed list isn't none, it's listed again until it ends, and it isn't woken). Unit tests: 6 (a failed later list keeps them), 8 (a reset forgets their times), 9 (a replacement item gets a fresh start), and a command's Stop through `thread/backgroundTerminals/terminate`. 10 is ported on both boxes: Stop on what it left running (`DELETE kuvo/agents/api/session/:id/background`) ends each command through Codex. The reference cleans the thread's terminals, `thread/backgroundTerminals/clean`; a terminal without a command (a task) isn't stopped by Rust, which stops commands only. 7.2 U90 covers taking up the terminals of an idle app-server after a keeper update: same holder and app-server PIDs, same command identity, start, output and Stop, no new turn. |
| 11–12 | Ported to agents-codex on both boxes: a Codex that refuses `initialize` is stopped each time it's tried, and one stopped while it starts (its account signed out) is stopped at once, not after the 30 s it's given. A stop now cuts a start short (`Shared::halt`), and signing out halts a start before closing the threads that wait on it. A start that fails or is halted waits (at most 10 s) for its holder to end (`Rpc::ended`). Shutdown waits for a start under way, so no holder is left starting as the resident goes: on Windows one outlived the resident by about 2 s with its journal open. An app-server's holder notes it `initialized` once it is (launched with `initialized: false`). A next resident stops one left uninitialized, its resident gone mid-start, rather than take it up: Codex would refuse a second `initialize`. That case is Rust-only, because the reference doesn't mark it. The fixture cleanup (`stopFixtureHolders`) stops holders whose records appear late and waits for those still starting. The case's cleanup waits for every stand-in Codex to end, and on a failure it shows the holders' records and lifecycle. On native Windows the case passed 10 runs in a row. |
| 13–14 | Rust: a stop while the holder starts, or while its sign-in is read, fails that start once the holder answers, and stops it (the same `Shared::halt`); a holder is never dropped half-started. |
| 15 | Not applicable: a conversation's actor handles one command at a time, so closing it waits for its start. The app-server it started is the account's, shared, and stops when idle. |
| 16 | 6.1 (vault and the sandbox). |
| 17–19 | Ported to agents-codex on both boxes, including an image it made (a picture) and one it couldn't make for a limit. |
| 20–22 | Ported. |
| 23 | Ported to agents-codex on both boxes. Codex's replies an older bridge saved with its directives as words are read as a reply is now as each page of them is read (`codex::read_kept_reply`, in `SessionStore::message_page`, an agent handover and the Library's citations), never by searching the whole transcript; a title with one is read so as the conversation is first needed (`codex::read_kept_title`). Another agent's words quoting one stay as they were. The reference also keeps a list of the files it found (`sessions.cited`), which nothing reads. |
| 24–28 | Ported. |
| 29–32, 34 | Ported to agents-codex on both boxes: answers turned down with words (in a turn, again and again, in Plan), the asking words, and a refused steer with a card up. |
| 33, 55 | Ported. |
| 35–49 | Ported to agents-codex on both boxes. An answer goes into the turn and ends the sleep it's in. A sleep that starts after its answer went in is told again once. Turned down while it sleeps, it's tried again into that sleep, after 1 s and then double each time up to 64 s, or into one that started in its place. One it heard and worked on isn't retold. Carried over from the reference into `codex/thread.rs` (`steer_answer`, `answers_on_item`, `retry`). The stand-in sleeps and turns steers down as the reference's own fake does. |
| 57 | Ported to agents-codex on both boxes. |
| 50 | Ported. |
| 51–54, 56, 58–60, 62 | Ported to agents-codex on both boxes: answers at a turn's edge, two cards, a message answering both, and counting refusals (stopped as finished with no work between, never with work). |
| 64 | Rust: a message from the app (synthetic) doesn't answer an open card (`Turn::steer`). No client route sends one in either box (the reference's `synthetic` is the bridge's own). Its proof goes with app notes into a coding agent's conversation (4.6). |
| 61, 63, 65 | Ported. |
| 66, 72, 73 | Ported (the policies Codex starts with; Plan declines an edit itself). |
| 67–71 | Ported: Approve All answers Codex's own asks and MCP tool asks with no card; Ask First asks for another server's tool and not for Kuvo Code's; in Plan another server's tool is its yes-or-no form; an MCP server's form comes back typed. |
| 74–89 | 6.1 (Codex run whole in the sandbox, bots' memory with 5.1, attachments copied in). |
| 90 | Ported (Computer Use plugins off at launch). |
| 91–92 | Rust gives each server the relay finds as `mcp_servers.<name>`: its relay URL, the conversation's own `Authorization`, never the server's keys. A changed set (a sign-in renewed) loads the thread again (`Loaded::servers`). The servers, their keys and a refused sign-in are the relay's, proven in `tool_sources.rs` (4.1c). A both-box case needs the engine's settings under the Rust box, which no agent case runs yet. Claude Code's equivalent isn't in conformance either, so it goes with the relay (4.1c). |
| 93–105 | 4.6 (your subagents as roles, spawned agents, writing to them). |
| 106–108, 110, 111 | Ported. 106 reloads the thread in place; the reference starts its app-server again. |
| 109 | Ported (Fast, Standard as null, nothing where none was picked). |
| 112–113 | Ported to agents-codex on both boxes. The commands a turn waits on are listed while they run, with what they printed, and Stop on one stops its turn: `foreground::Foreground` in the turn runtime, for every agent's `shell` step. One that ends leaves the list, and what it printed can still be read. `DELETE kuvo/agents/api/shell/:id` stops one listed command through `Background::stop`. |
| 114 | Ported to agents-codex on both boxes: an added account removed while its Codex works ends the turn as stopped, without Stop. Signing out mid-turn is ported as well: Codex is told to sign out and the turn fails as "Codex stopped." |
| 115–119 | Ported. |
| 120 | Ported to agents-codex on both boxes: Stop during a summary tells Codex to stop its own turn, and the summary row says it failed. |
| 121 | Ported to agents-codex on both boxes: a thread it goes on with hears what changed in its instructions with your next message, once. |
| `test.each`: a terminal's start relative to the lead's instruction (4) | Rust: a listed command keeps the start heard from its `item/started` (unit test). Holding the lead's finish on it is the work watcher's (5.1c-6b), which reads that start from the background file. |
| `test.each`: thinking, a step or more words after asking (3) | Ported to agents-codex on both boxes. |

An adopted Codex app-server keeps its launch-argument and open-file-policy fingerprint in its
holder. A missing or different fingerprint releases the server after recovered turns, commands
and short-lived uses settle; a pending turn keeps its old server, and the next launch waits for
the stopped process to exit before resuming the same thread. Rust-only agents-codex scenarios
cover a quiet and a running outdated holder, a matching holder, and an outdated holder with
background terminals. The legacy missing-field cases also ran with beta.56 as predecessor.
The background command count remains immediate; the individual row now settles for one
second (Activity's no-flicker behaviour), so case 4 waits for the row rather than assuming
it is already displayed when the turn ends.

The program updater is shared, in `kuvo_agents::program_updates`: which version
you have, the newest, the installer that owns it (its own updater, an npm
global, a Homebrew keg or cask), and the update. Its outcome is kept for every
client. Its records (`agents/program-draining`, `agents/program-installing`)
are the reference's, so mixed versions see each other's, and a next resident
takes one up. An agent says how its program is updated (`Agent::program`).
Codex's own installer updates it with `codex update`; otherwise npm's
`@openai/codex`. After an update, each account with the program runs it
(`Agent::program_updated`): Codex's app-server starts again once nothing uses
it. Unit tests cover the versions, the owners and a real program's update, a
failed one, a timed-out hold and one a next resident takes up. Claude Code
updates the same way (`claude update` on its settings' channel, else npm's
`@anthropic-ai/claude-code`), and each conversation's Claude Code starts again
at its next message.

### Accounts rows, updates and the agents' feed (4.2)

The reference's `box/src/shared/routes/index.ts` declares all of `kuvo/agents/`
as pass-through to its bridge, so the bridge's routes had no specs. The Rust box
serves each `kuvo/agents/` route the app uses from its own spec. These came
with this row, each 1:1 and for every agent:

- `GET kuvo/agents/api/integration` and `…/:provider`: Settings › Accounts'
  rows (`account_rows`). Each agent's facts are kept by kind, for all five
  agents: its sign-in methods, its installer, and how signing out goes. An
  account shows them whatever adapter runs it here. Grok's and Antigravity's
  `Agent::program` is 4.3's (`Flavour::program`); Cursor reads no program, as in the reference.
- `POST kuvo/agents/api/integration/:provider/install`, the maker's installer.
- `POST kuvo/agents/api/kuvo/updates[/:provider]`,
  `DELETE kuvo/agents/api/kuvo/updates/:provider?at=`, and the update notices
  (`program_updates::notices`, `agents/update-notices.json`).
- `GET kuvo/agents/api/session/active`, `GET kuvo/agents/api/session/:id` and
  `POST kuvo/agents/api/session/:id/model`. The reference takes a model whose
  provider is no agent's as an engine model its bridge follows (`engineTurns`).
  The Rust box refuses it: a coding-agent conversation carried to the engine is
  4.6's.
- `GET kuvo/agents/api/event`, the agents' feed, which the app follows on the
  line for Accounts. It's one agent-neutral broadcast (`feed::Feed`) on the
  resident's agents.

Proven on both boxes by `agents-updates` (program-updates.test.ts's cases and
update-notices.test.ts's, with Codex and a stand-in npm registry,
`KUVO_TEST_NPM_REGISTRY`) and `agents-session-reads`. Both areas follow the feed
through the line. The reference's case that an update throwing as it's asked
ends failed has no Codex equivalent; Rust's `update` can't throw, and a program
that can't start ends as failed with what it printed.

The reference's feed sends these. Rust sends them now:
`server.connected`, `server.heartbeat`, `integration.updated`, `model.updated`,
`kuvo.updates.notice`, `kuvo.updates.notices.updated`,
`kuvo.agent.account.changed` (Codex), `session.created`, `session.renamed`,
`session.metadata.updated`, `session.deleted`, `session.model.selected`,
`session.agent.selected`, `session.background.updated`, `permission.asked`,
`permission.replied`, `form.created`, `form.replied`, `form.cancelled`,
`session.inbox.enqueued`, `session.inbox.delivered`, `session.inbox.cancelled`,
`session.inbox.delivery.changed`, `session.execution.started`,
`session.execution.succeeded`, `session.execution.failed`,
`session.execution.interrupted` and `session.idle`. Each conversation's event
names its folder (`location`).

The rest go with the open rows that bring their sources:

- A turn's steps as they stream: done (#5221). The transcript writer
  (`turn_projection.rs`, `turn_told.rs`) tells `session.step.started` and
  `.ended`, `session.text.*` and `session.reasoning.*` (with `ordinal` and
  `at`), `session.tool.input.*`, `.called`, `.progress`, `.success` and
  `.failed`, `session.synthetic`, `session.compaction.started`, `.ended` and
  `.failed`, `session.usage.updated` and `session.metadata.updated` once each
  is written, for every agent and for subagents on the bridge's feed
  (conformance `agents-streaming`, and OpenCode's in `agents-opencode`). A feed
  that falls behind ends, so its client reads again. Still to come:
  `session.shell.started` and `.ended`, `shell.created`, `shell.exited`.
- `session.updated` (a conversation carried in), `session.viewed`,
  `session.revert.*`, `kuvo.review.updated`, `kuvo.btw.*` and `kuvo.handoff`:
  4.6.
- `kuvo.group.*`: 5.3. `kuvo.limits.updated`: 5.4. `kuvo.auto.updated` (Custom
  Auto's lists): 6.1.

The live case (`agents-codex-live`) ran once on macOS with Codex CLI 0.171.0 on
GPT-6-Luna, picked from the box's own model list. Its turn ran a command for 25
seconds across a release switch. The next resident took up the same app-server
(the same holder and child) and finished the turn, and the command's file was
there. Codex asked no approval for it. The case used a scratch HOME,
CODEX_HOME and PATH, and dropped every inherited variable. The sign-in was a
read-only copy in the scratch Codex home, made minutes after its last refresh,
so Codex had no reason to refresh it. It went with the scratch folder.

By non-whitespace characters, the adapter (`codex` and its modules, without
tests) is 1.10× `codex.ts` and `codex-citations.ts`. The updater is 1.51×
`updates.ts` and `maintenance.ts`. That count includes the session hold,
whose reference is in `sessions.ts`, and leaves out the reference's
installer, which isn't ported here. It's to be looked at again in 9.0.

### Verification

| Platform | agents-codex, Rust | agents-codex, TypeScript | agent-turn-fixture | Live GPT-6-Luna keeper switch |
|---|---:|---:|---:|---|
| macOS | 94/94 | 78/78, 2 skipped (Rust-only) | 6/6 | Passed |
| Linux x86-64, lokum (musl) | 94/94 | — | 6/6 | — |
| WSL2, Ubuntu 24.04 (musl) | 94/94 | — | 6/6 | — |
| Native Windows x64 | 94/94 | — | 6/6 | — |

| Platform | agents-updates, Rust | agents-updates, TypeScript | agents-session-reads, Rust | agents-session-reads, TypeScript |
|---|---:|---:|---:|---:|
| macOS | 9/9 | 9/9 | 4/4 | 4/4 |
| Linux x86-64, lokum (musl) | 9/9 | — | 4/4 | — |
| WSL2, Ubuntu 24.04 (musl) | 9/9 | — | 4/4 | — |
| Native Windows x64 | 8/8, 1 skipped (links to programs are Unix's) | — | 4/4 | — |

On Windows the PATH finds `codex.CMD`; the command shown to update it by hand is still
"codex update", as people type it.

"Two asked in one turn" answered before Codex began the sleep it asked from, on WSL, and that answer was told again as the sleep began, as the reference does. The case now waits for the sleep, as the next case does.

Seen once: one case of agents-codex failed against the reference on macOS after the merge of main at c8d59d9da and passed on two reruns (unnamed in that run's output).

The reference's answer to the sleep that replaces one that turned it down (case 47) is the answer as it was or as retold, depending on which reaches it first. The case accepts either.

On Windows, a cross build's `libunwind.dll` sits beside the box. The keeper
cases put that folder on the PATH.

## Background work priority (4.9)

An agent's process and the commands it starts are background work. The resident,
keeper and holder (which reads the agent's output and sends its stream to the
resident) keep their ordinary priority. User-opened terminals keep their ordinary
priority; terminals launched by agents inherit the agent's lower priority. There
are no reserved cores. A new agent or heavy background start waits during critical
memory pressure without stopping work already running. Linux uses the kernel's
`MemAvailable` estimate with a 64 MiB floor because it has no system-wide critical
pressure classification.

The initially planned switch to ordinary priority when a conversation is opened
was dropped: an unprivileged process on macOS and Linux cannot undo the lowered
nice value, and children launched after promotion would inherit the wrong class.
The agent therefore stays at low priority from launch; the conversation's holder
and resident do not. No privileged helper or desktop change is needed.

The existing holder, agent and engine-session cases exercise the same conversation
routes, transcripts and handover on both implementations; there is no TypeScript
priority policy to port. `kuvo_os`'s priority-tree scenario queries the class of a
real child and the ordinary process it launches, without altering the parent.
The memory-floor scenario supplies critical pressure at the OS seam and proves a
real child is deferred until pressure clears. The wake-up tool now uses the same
process owner and priority seam as the other agents' commands.

### Responsiveness on macOS

An exact build of the preceding revision and the new build each ran three idle
turns and three turns while ten bounded CPU burners ran as ordinary descendants
of a stand-in Codex agent. The measurements start at the desktop prompt and end
at the first feed event announcing the single immediate reply's completed turn;
live step deltas in this feed belong to 4.6. Each phase started below a one-minute
load of 8. No test used the user's conversations or working folders.

| Milliseconds, three samples | Idle | With ten CPU burners |
| --- | --- | --- |
| Before | 100, 113, 118 | 239, 115, 246 |
| After | 125, 132, 146 | 102, 121, 115 |

Before, the resident, holder, agent and all ten children reported nice 0. After,
the resident and holder reported nice 0 and the agent and all ten children nice
20. The loaded reply after the change took 64/81/75 ms to the agent's emission and
38/40/40 ms from that emission to the desktop feed, within one second of idle.
The baseline was already within the target under this bounded synthetic load;
the result does not claim to reproduce every kind of real machine contention.

The two-turn Claude conversation differential was also run against the reference,
the preceding Rust revision and the new revision. The Rust-to-Rust request
answers matched. The TS-to-Rust comparison reports the same 34 request-difference
paths before and after (transcript metadata, generated message IDs and shape
differences already outside this row). Complete inventories are not byte-identical:
the two Rust runs differ in per-run identity, timestamps, SQLite fingerprints and
the asynchronous Insights scan's progress when the fixture stops. No new saved
priority or memory-floor state is introduced.

An agent start waiting for memory can be cancelled by Stop, replacement or
shutdown before it launches a holder; a start already admitted still uses the
holder's bounded handshake and normal turn lifetime. The old shared engine's
supervisor waits inside its start operation, so an outstanding start at critical
pressure can defer that supervisor's drain command until pressure clears. The
legacy engine launch is being removed in 4.7d rather than adding another
supervisor mechanism here.

### Verification

| Platform | Parent / agent / ordinary descendant priority | Memory admission |
| --- | --- | --- |
| macOS | 0 / 20 / 20 in the normal-priority measurement; seam scenario also passed in the low-priority test lane | Defers, resumes and cancels immediately; real holder creates nothing on cancellation |
| WSL2 (static Linux musl) | nice 0 / 15 / 15; agent and descendant I/O class 24576 (idle) | Defers and resumes |
| Native Windows | normal (32) / below normal (16384) / below normal (16384) | Defers and resumes |

The PC process lists were clear before and after and the disposable folders were
removed. The Linux proof ran in WSL; there was no matching pre-existing container
image for the capped run on lokum. The platform readbacks preceded the
platform-independent cancellation wiring; its new tests passed on macOS.

Final conformance (engine-sessions, holder, all actual agent adapters, account and
session reads, agent turn fixture, agent tools, wakes, agent bots and engine
golden): Rust 348 passed of 349, with the existing 4.6 seen-cursor TODO; the
reference 325 passed of 349, with 24 expected skips. Both engine-sessions runs
passed 81/81. The fixture-enabled Rust binary passed all eleven account/session/
turn fixture cases, including Stop and keeper handover. The real Claude adapter
case cancels a new start without creating a holder, then starts and hands over
the conversation normally. Its existing account-probe fixture now seeds dummy
local sign-in files, as required by the file-only check introduced in 4.8.

The final differential again matched the Rust-to-Rust request answers, with no
new TS-to-Rust request difference paths. One real OpenCode Go turn on DeepSeek
v4.1 Flash passed in the isolated live case; its scratch key and home were
removed. Workspace test-target and TypeScript type checks passed.

## 4.11 — letters now, and next-step delivery

Deliberate difference from TypeScript, requested by the user (Work Queue #5057):
`send_message` uses Send Now by default, even for a busy conversation owned by a coding
agent. `delivery: "steer"` waits for its next step; `delivery: "queue"` waits for its
turn. An idle conversation starts a turn, unless it was stopped with a held queue.
Local confirmed answers retain `text` and `isError` and add a delivery disposition;
mail to another computer remains asynchronous and cannot promise its eventual
disposition before the receiving computer confirms it.

- Claude Code and Codex hand the input to the running native turn, with the existing
  native receipt gate. An uncertain receipt is not sent twice. A confirmed native
  refusal waits for the turn's own completion instead of interrupting it.
- OpenCode on its own server steers natively (`delivery: "steer"`), heard at its next step.
- The pinned Grok and Antigravity ACP wire is version 1 (`session/prompt` completes with
  a stop reason). Neither agent admits a second active prompt; there is no native
  mid-turn receipt to recover. Sending uses the next turn, without a synthetic Stop.
- Cursor's pinned SDK 1.5.3 exposes optional `Run.steer` for cloud runs only (its
  README and `Run` declaration). Kuvo uses local runs, which have no such receipt.
  Send Now selects the next input but never cancels a local run. Both ordinary
  steer and explicit Send Now wait for the original turn to finish when the adapter
  cannot take a message while working.
- `agents-steering.test.mjs` holds these agents at a tool step and at a later
  boundary: a message stays queued until their natural completion, with no cancel.
  Native steers still reach the active turn, and a native Auto attempt taking over
  from another maker can take a waiting steer.

| TypeScript scenario or contract | Rust proof |
|---|---|
| `agent-tools.test.js`: 171 named letter, 180 stopped queue, 220 legacy wait, 226 no such name, 235 message limit | `tools`, `agent-tools.test.mjs` (receipt and new timing), `work-elsewhere.test.mjs` (remote letter timing) |
| `agents/sessions.test.ts`: 261 message while working, 292 Stop holds, 324 idle queue, 368 program drain | `kuvo_agents/tests/inbox.rs`; new delivery flag remains a steer rather than being downgraded for a non-steering agent |
| `agents/sessions.test.ts`: 1610 native steer, 1632 non-native steer waits for turn | `agents-steering.test.mjs` (Claude Code, Codex, Grok, Antigravity); the non-native cases wait for natural turn completion |
| Queue Send Now and steer, stopped/held line, retry and reorder (`queue-items.test.ts`, `queue-stop.test.ts`) | Existing `engine-sessions`, new `agent-tools` case; `kuvo_agents/tests/inbox.rs` selected message goes first |
| OpenCode native steer and engine next-step boundary | `agents-opencode.test.mjs`, `engine-steering.test.mjs` on the pinned engine and a labelled model |

The side-by-side synthetic busy-engine scenario compared the same three requests and
both resulting homes. The new reply has only the added delivery field; the new queue
file is unpaused with a resume timestamp, as for Send Now. The engine's message
payload and all other answers match (each box generates its own message ID).
A baseline comparison with the pre-fix Rust binary has the same unrelated home
differences (setup keys, usage index, generated timestamps and runtime directories).
The new field and the saved resume are deliberate, not comparison exclusions.

The existing remote-work approval case explicitly seeds the Auto mode it describes
and checks each implementation's exact refusal: Rust presents it as Ask First until
6.1 (no permission behavior changed).
The shared route fixture now waits for the engine's actual event stream before
injecting a live event. Native Windows repeatedly missed the first finish event
because the initial route answered before the stream subscribed; with the gate,
the unchanged work scenario passed (15/15). One unrelated agent-program-update version
check failed once and passed its single focused rerun; its test already includes
the program's reported state on failure. The unchanged TypeScript Codex background
terminal Stop case timed out once and passed its single focused rerun.

Platform proof — the exact final binaries (cross-checked by hash) ran the new
steering area (11/11), agent tools (4/4), OpenCode (16/16, including its long
active prompt and next tool completion), and the native engine's next-step
case (1/1) on macOS, static Linux musl under WSL, and native Windows. The
preceding cross binaries also passed engine-sessions 81/81, holders 12/12,
tools 10/10 and remote work (WSL 6/6; Windows 5/5 and the Unix-only timer skip).
The final native work suite passed 15/15 with the synchronized fixture. On macOS,
the final engine-sessions (81/81), holders (12/12), Grok (10/10), Antigravity
(11/11), Claude routes (20/20), session reads (4/4), native session and turn
fixtures (10/10), tools (10/10), work (15/15), remote work (6/6), and engine
golden home (1/1) passed; notices passed with the existing machine-side skip.
The final Claude turn and Codex guards passed (59 passed, one existing 4.6 TODO;
100/100, respectively). The move and letter guards passed (70 passed, one
two-binary reach-file comparison skipped). The TypeScript
reference ran the shared engine, agent, tools and work scenarios and the golden
home; new steering behavior is deliberately Rust-only. The inbox integration
tests (28/28) and ACP projection unit tests (4/4) also passed.
All model-facing scenarios here use stand-ins; no live sign-ins were copied.

## 4.10 — Side-by-side agent updates

Deliberate difference from TypeScript (Work Queue #5056): updating a coding agent never
waits for running turns, never times out waiting for them, and never locks new turns out.
The TypeScript box is frozen and keeps its turn-wait behaviour; side-by-side cases skip
the TypeScript reference with a one-line reason while all shared cases remain green on
both boxes.

- **Side-by-side store (`program_updates/store.rs`).** Each discovered executable is
  fingerprinted and staged into `<home>/run/agents/programs/<program>/v_<key>/` (standalone
  binaries including Windows `.exe`, Unix scripts, Windows `.cmd`/`.bat` shims with sibling
  scripts, and npm global packages; macOS `.app/Contents` bundles pass through without
  duplicating the app). `current` records the active `v_<key>` directory.
- **OS file leases and cleanup.** Each held child process acquires a shared OS file lock on
  `v_<key>.lease` in `hold/worker.rs` (zero changes to `hold/1`, so resident restarts and
  Rust-to-Rust holder adoption keep the lease on the child's own version). Staging is
  serialized by `install.lock`; lease acquisition and retirement are serialized by
  `leases.lock`. When the last holder for an older version exits, its lease release renames
  the old version directory aside and deletes it (with Windows retry for transient file
  handles). Startup sweeps unused version directories, retired/aborted staging folders,
  orphaned lease files, and legacy `agents/program-draining` / `agents/program-installing`
  directories.
- **Immediate cutover per adapter.** Codex (`codex/server.rs`), Claude Code
  (`claude/thread.rs`), and shared ACP (`acp/server.rs`, covering Grok and Antigravity
  `agy`) start new turns and new agent processes on the newly staged version at once, while
  existing processes with active turns retire cleanly once idle and exit so their old version
  directory is removed. Adopted holders running a superseded staged version are marked
  outdated and retire once their recovered turns finish. OpenCode stays pinned with each box
  release under `<home>/engine/<version>/`; Cursor currently runs through the Bun SDK
  (`RuntimePackages`, no installed CLI yet) and will inherit the shared staging path if a
  CLI is added in 4.5.
- **One update per program, one state in Settings › Accounts.** Only one update runs per
  program at a time; concurrent asks join it. In `account_rows.rs`, only the primary account
  row carries `latestVersion`, `outdated`, `updateCommand`, `updates`, `programUpdate`, and
  `updateAll`, while added accounts still show `version`. The turn-wait timeout path and
  `session_runs/programs.rs` drain gate are removed; failed installs report the installer's
  output plainly with Retry.

| Verification | Unit (`program_updates`) | `agents-updates` conformance |
|---|---:|---:|
| macOS (Rust) | 12/12 | 13/13 (1 TS-only wait skipped) |
| macOS (TypeScript reference) | — | 9/9 (5 Rust-only skipped) |
| Linux x86-64, lokum (`--cpus=1 --memory=1g`) | 12/12 | 13/13 (1 TS-only wait skipped) |
| WSL2, Ubuntu 24.04 (static musl) | 12/12 | 13/13 (1 TS-only wait skipped) |
| Native Windows x64 (`gnullvm` + `libunwind.dll`) | 9/9 (incl. running `.exe` lock test) | 12/12 (2 skipped: TS-only wait, Unix symlink) |

All four applicable agents (Codex, Claude Code, Grok, Antigravity) have side-by-side
conformance cases verified on all four platforms using stand-ins (never running live `agy`
or any browser-opening command). Size: `program_updates/{mod,versions,notices,store}.rs` is
1,882 lines / 54,705 non-indent chars vs 725 lines / 33,852 non-indent chars for the four
TypeScript files it replaces (`maintenance.ts`, `updates.ts`, `update-notices.ts`,
`shared/agent-updates.ts`; 1.62× chars, adding side-by-side staging and OS leases while
deleting 493 lines of drain/hold logic).

## Cursor on its own pinned Bun (4.5 + 4.7f)

Cursor (`@cursor/sdk` `1.5.3`) runs through an embedded Bun sidecar (`kuvo-cursor-worker.mjs`)
using its own small pinned Bun (`1.4.5`) instead of the 232 MB OpenCode binary. Nothing for
Cursor downloads or starts until Cursor is set up or used. The SDK runtime is installed in a
versioned sibling folder (`agents/runtime/cursor-1.5.3`) so a running 1.0.35 worker keeps its
original dependencies. Its held turn can finish after a box handover, and the following turn
reopens the saved agent with the new version.

### Pinned Bun runtime (4.7f)

`kuvo_agents::cursor::bun` pins official `bun-v1.4.5` release zips with SHA-256 digests for all
eight supported targets (`darwin-aarch64` 37.98 MB, `darwin-x64-baseline` 41.46 MB,
`linux-x64-baseline` 48.96 MB, `linux-x64-musl-baseline` 46.04 MB, `linux-aarch64` 48.76 MB,
`linux-aarch64-musl` 45.68 MB, `windows-x64-baseline` 51.92 MB, `windows-aarch64` 46.78 MB).
On Linux, runtime glibc-vs-musl detection picks the matching archive even when `kuvo-box` itself
is statically linked with musl.

Downloads stream into a temp file beside `<home>/run/agents/programs/bun/`, verify SHA-256 before
extracting only `bun` / `bun.exe` (rejecting zip-slip paths and oversized entries), and stage
side by side under `<home>/run/agents/programs/bun/v_<version>/` via `program_updates::store`
(`install_version` / `ready_version`). Held Cursor workers inherit the existing shared OS file
lease on `v_<version>.lease` in `hold/worker.rs`; when the pin advances, running turns finish on
the older Bun and the old directory retires when its last lease drops.

### Deliberate differences from TypeScript

- **Own small Bun instead of OpenCode (`4.7f`):** TS ran `@cursor/sdk` on OpenCode (`BUN_BE_BUN=1`);
  Rust downloads its own pinned Bun `1.4.5` only on first Cursor setup or use.
- **Lazy account probe & disk model catalog (`4.8`):** TS loaded `@cursor/sdk` when listing accounts
  or models; Rust reads only local `CURSOR_API_KEY` / `<home>/agents/cursor/auth.json` and its
  per-provider cache under `<home>/run/agents/cursor/catalogs/<provider>.json`, returning a
  provisional `default` model until sign-in or the first turn warms the catalog over the live
  worker's existing RPC channel (zero extra Bun spawns).
- **Single-process `inspect`:** Account validation (`Cursor.me`) and model discovery
  (`Cursor.models.list`) run together inside one sidecar call (and inline at the end of browser
  OAuth sign-in) instead of separate processes.
- **Per-session held actor (`cursor/thread.rs`):** Every Cursor session runs in a held Bun worker
  at background priority (`Priority::Background` + `wait_for_background_memory`), adopting active
  and idle workers across Rust-to-Rust updates, keeping handed-over turn sinks open while the old
  resident exits, and stopping un-adopted recovered workers via `let_go`.
- **No Plan mode / no Auto mode:** `mode` is always `"agent"`; the Ask First one-time notice omits
  the retired Plan-mode sentence.
- **Steering and next-step delivery (`4.11`):** `takes_steers()` is `false`.
  The local SDK cannot steer a running turn, so Send Now selects the next input
  without canceling its active run. It and explicit next-step or after-turn
  delivery all wait for the turn's own completion.

### TypeScript scenario coverage (`cursor.test.ts` and `bridge-update-cursor.test.ts`)

| TypeScript scenario | Rust proof / owner |
|---|---|
| `cursor.test.ts` L137: stopping during startup closes late agent and sends nothing | `cursor/thread.rs` (`start_cancel` across `ensure_runtime`, `spawn_worker`, `ensure_agent`) |
| `cursor.test.ts` L159: limit error preserves `resetsAt` | `cursor::projection::tests::parses_resets_in_and_limit_error`, `agents-cursor` ("compact is refused and usage limit preserves resetsAt") |
| `cursor.test.ts` L172: `/compact` refused without sending | `agents-cursor` ("compact is refused and usage limit preserves resetsAt") |
| `cursor.test.ts` L182, L234–354: Kuvo tools & computer MCP servers via relay | `cursor/thread.rs` (`build_mcp_servers` via `ToolRelay::http_tools` + `relayed_servers` + tools-hash restart); relay credential/refresh/env tests owned by 4.1c (`tool_relay`) |
| `cursor.test.ts` L208, L432: custom subagents and subagent Stop | Owned by row 4.6 (subagents) |
| `cursor.test.ts` L358: thinking, tools (`shell` streaming, `edit` diff, `read` error), step split | `cursor::projection::tests::maps_turns_tools_steps_and_usage_counting_thinking_once`, `agents-cursor` ("streaming turn…") |
| `cursor.test.ts` L391: reply only in run result | `cursor/projection.rs` (`finish_result` fallback text when `!saw_text`) |
| `cursor.test.ts` L399: run error fails turn with Cursor's words | `agents-cursor` (limit/error), `cursor::projection::tests::rewrites_model_refusal` |
| `cursor.test.ts` L408: Stop mid-turn cancels run, keeps output, aborts running tool | `agents-cursor` ("Stop mid-turn cancels Cursor's run…") |
| `cursor.test.ts` L458, L467, L489: Approve All, Ask First sandbox + one-time notice, mode switch restart | `agents-cursor` ("asks: … Ask First enables sandbox + one-time notice"), `cursor/thread.rs` (`approving` change restarts worker & resumes `cursorAgent`) |
| `cursor.test.ts` L479: Plan mode for group seat | Retired (no Plan mode anywhere) |
| `cursor.test.ts` L511, L523: last-turn usage wins, thinking counted once, fallback to run usage | `cursor::projection::tests::maps_turns_tools_steps_and_usage_counting_thinking_once`, `agents-cursor` ("streaming turn…", "usage is counted once in Insights") |
| `cursor.test.ts` L646–790: sandboxed fence execution, attachments, worker crash recovery | Sandbox/Auto fence postponed past 0.8 (`rust-box.md` 6.1); worker crash handling in `cursor/thread.rs` (`on_worker_gone` + restart on next turn); image/file attachments in `prepare_message` |
| `bridge-update-cursor.test.ts` L89, L116: active turn handover + idle worker reuse across update | `box/crates/kuvo-box/tests/cursor_threads.rs` (active handover on same worker PID, handed-over sink kept open, idle worker reuse on turn 2, `let_go` stops stale recovery) |
| Row 4.7f / 4.8 / 4.11 / 5.4 additions | `agents-cursor` (lazy startup, pinned Bun HTTP download + SHA-256 + staging + real Bun execution, browser OAuth + cancel + API key + sign-out, Accounts disconnect withdrawing live limits rows, `kuvo/sessions/:id/asks` via `Target::Agents`, Insights counted once without double-counting tokens); `agents-steering` (Send Now, next-step at tool boundary, queued after turn); `cursor::bun::tests::*` (platform table, checksum rejection, pin upgrade with OS leases) |

### Idle measurement, differential run & size

- **Opening with Cursor not set up (macOS):** `0` child processes, `0` holders, `0` Bun download
  requests, `run/agents/programs/bun` absent, `agents/runtime/cursor` absent; resident RSS 89.67 MiB
  after `kuvo/info`, `integration`, `models/offered`, `models/offered?refresh=1`, `sessions/list`,
  and `limits`.
- **Two-box differential (`protocol/conformance/differential/cursor-conversation.mjs`):** Two-turn
  Cursor conversation with thinking, `read` tool, step split, and usage tokens ran against both
  `box/dist/kuvo-link.js` and `box/target/debug/kuvo-box`. All Cursor transcript text, reasoning,
  tool calls/results, usage counts, `session.json`, and `kuvo/work/background` responses matched;
  only the existing cross-agent runtime differences (message ID format, timestamps, phone-suffix
  fallback, setup keys, and Rust's `run/agents/cursor/catalogs/cursor.json` cache) differed.
- **Size (non-test non-indent chars, rustfmt-formatted):**
  - TS base: `box/src/agents/agents/cursor.ts` (43,342) + `box/src/agents/agents/cursor-worker.ts` (9,265) = 52,607 chars (1,235 lines).
  - Rust adapter (`cursor.rs` 16,033 + `cursor/worker.rs` 13,305 + `cursor/projection.rs` 15,966 + `cursor/thread.rs` 23,135) = 68,439 chars (2,900 lines; **1.30×** base, including lazy catalog cache and embedded worker script).
  - Rust 4.7f pinned Bun store (`cursor/bun.rs`): 7,620 chars (318 lines; Rust-only). Combined 5 files: 76,059 chars (**1.45×**).
- **Live Cursor turn:** Pending — the user's Cursor free-plan account is signed in on their MacBook
  Pro, not this Mac mini; no live sign-in was touched or attempted.

### Verification (4.5 + 4.7f)

| Platform | `kuvo_agents` `cursor::` unit | `cursor_threads` holder | `agents-cursor` | `agents-steering` | Real Bun 1.4.5 download + turn |
|---|---:|---:|---:|---:|---|
| macOS (Rust, at the final tip) | 6/6 | 1/1 | 11/11 | 12/12 | Passed (`1.4.5`, 84.55 MiB extracted, 8.0 s) |
| macOS (TS reference) | — | — | 8/8 (3 Rust-only skipped) | — | — |
| Linux x86-64, lokum (musl, 1 CPU / 1 GB) | 6/6 | 1/1 | 10/10 (1 skipped: no preinstalled bun) | 12/12 | Passed (`1.4.5`, 102.42 MiB extracted, 9.4 s) |
| WSL2, Ubuntu 24.04 (musl) | 6/6 | 1/1 | 11/11 | 12/12 | Passed (`1.4.5`, 102.42 MiB extracted, 12.2 s) |
| Native Windows x64 (`gnullvm` + `libunwind.dll`) | 6/6 | 1/1 | 11/11 | 12/12 | Passed (`1.4.5`, 110.03 MiB extracted, 10.1 s) |

The WSL and Windows runs used cross builds of the tree just before the last merge of `main`, which
changed nothing in Cursor's files; the macOS runs, `engine-sessions` (54/54) and the compile checks
are at the final tip. The `cursor_threads` test left a `kuvo-box hold` process running on macOS and
WSL: a holder whose agent had already exited and that had no controller ignored a stop request
(`hold/worker.rs` `stop` cleared its departure time) and waited out its 15-minute linger. It now
leaves at once, and `cursor_threads` asserts that no holder is left; the WSL and Windows runs above
were before this change and are not rerun.

## 4.6 — Conversation continuity

This section records the source scenarios and their proofs, including the
checkpoints at which the port was exercised. The final source-case index below
separates normal-use cases from rare and superseded ones. The conversation handoff and Kuvo reviews were removed; the history
prefix in `agents/handover.ts` is a different feature and remains.

| TypeScript source scenario | Class | Rust boundary / remaining work |
|---|---|---|
| `sessions.test.ts`: moving between agents — the next sees its missed history, the original agent sees only the intervening turns; a same-agent model change doesn't repeat history | A | `agents-session-reads` carries a seeded conversation to a new agent, sends a second turn, returns to a previously used Codex thread, and checks native prompt text separately from the saved user row. Claude, Codex, Grok and Antigravity stand-ins exercise the shared history cursor. Cursor is covered by the carried-history child case in `agents-subagents`. OpenCode native history has its own area. |
| `sessions.test.ts`: a conversation the agent couldn't pick up again is handed all of it | A | `agents-session-reads` refuses the old Codex native thread and checks the replacement's received history. |
| `sessions.test.ts`: old single-agent state remembers the conversation | A | `saved_sessions` migrates the old top-level native state into its owning slot, including the last seen transcript row. |
| `bridge.test.ts`: the words preceding a file change stay before it; messages sent during another agent's turn are still requests | A | `agents-session-reads` checks word/file order at the native prompt; `handover.rs` integration test checks the partial turn, earlier cursor, and late messages already taken by the next agent. |
| `sessions.test.ts`: a session whose agent hasn't seen it cannot be summarized | A | The former 4.6 TODO in `agents-claude-turns` now tests the cursor rather than presence of vendor state. |
| `sessions.test.ts`: agent stopped or failed, messages missed during steering, native turns begun on their own, Auto retry in a partially completed turn, switching model mid-turn, branch from a message | A | Cursor writes distinguish failed starts and missed messages. The branch case proves copying only earlier rows, giving the copy fresh native history and usage lineage, omitting old pin/archive/starter marks and refusing children or missing messages (both binaries). The model-switch case selects another maker, queues one synthetic note without steering the old agent, and then resumes the same request on the new maker after Stop. Both binaries pass. The later Custom Auto and own-turn sections record their completed cases. |
| `sessions.test.ts`: a conversation from the engine carries on with all its history | C (old engine place) | OpenCode's import path in `acp/opencode_history.rs` keeps the native ID and records its imported history as already seen. `agents-opencode-history` exercises listing, reading and continuing it. |
| `transcript-storage.test.ts`: opening legacy chat retains its pictures; save only new or changed messages; usage and artifact projection survives migration | A | `saved_sessions` covers legacy/SQLite pagination and incremental message updates; `library` proves backfill reads the current artifacts projection even with an old rollback JSON copy beside it. Legacy inline picture retention is confirmed by the later native update/storage section. |
| `transcript-memory.test.ts`: listing doesn't parse pictures; Insights doesn't decode huge tool bodies | A | Header-only inventory and SQLite projections are already present; bounded legacy pagination now deserializes one row at a time and skips rows beyond an oldest-first page. `saved_sessions` exercises the narrow legacy Insights reader on a 48 MiB tool output, including a stopped streaming input and a completed skill with escaped Unicode. A 128 MiB header-only listing probe is recorded below. |
| `subagents.test.ts` (5); adapter tests' "Your subagents" sections (Claude, Codex, Cursor, ACP) | A | `agents-custom-subagents` checks the native definitions and model IDs for Claude, Codex role files (including a denied shell), Grok plugin, and Antigravity profiles (including removing a custom role). These cases pass on both boxes; the first three failed on the earlier Rust binary. The Cursor child case also verifies the configured role on the native SDK. The four direct Rust custom-subagent cases also pass (whole-tool denial versus a partial or Ask rule, account aliases and foreign models, native role names/files, OpenCode default model layer). The matching frozen reference direct suite, including transcript-memory and storage, passed 9/9. The later child-policy and custom-role cases also prove execution rules, foreign defaults and reload. |
| `sessions.test.ts` subagents: a child's task, own steps and finish, parent linkage and deletion; Stop | A | `agents-subagents` exercises an ACP Grok child with its own text, tool call, active row, disabled messages, parent linkage, eventual finish and deletion; a second case stops the child without ending the parent, and discards late frames. A Claude foreground Task has its own transcript, and completion keeps the link. All three failed with the earlier Rust binary and pass with the reference and Rust. |
| Claude's background and message forwarding cases; Codex spawned-agent cases; concurrent ACP/Antigravity and Cursor child cases | A | `agents-subagents` now also proves a spawned Codex thread and a Claude background Agent continue writing their own transcript after the parent ends, remain active while doing so, and finish independently. Both new scenarios failed on the earlier Rust binary and pass on both boxes. Native Claude parent relay, direct Codex input after a completed turn and native Stop for both, plus Cursor child settings and steps, now have binary scenarios. The Antigravity native record case proves two children (including their requested models, separate steps and an unstarted/refused task not listed) on both binaries. The later child/holder and permission sections prove parent-driven resume, child permissions, nested children and holder recovery. An unknown ACP child is associated only with a single unambiguous active parent, never guessed among concurrent parents. |
| `keywords.test.ts` side questions, follow-ups, threads/events, attachments, restart, conversation deletion | A | `agents-side-questions` proves a Codex one-off read-only answer, text attachment, follow-up containing an earlier answer, live thread frames, restart, explicit thread deletion and parent deletion; the parent transcript remains unchanged. It failed on the earlier Rust binary (no route) and passes on both boxes. Another case proves a saved answering row resumes once, a follow-up receives the earlier pending context, Custom Auto skips a held list entry, the unrelated explicit maker is refused, and orphan threads are pruned. Both binaries pass. A resident shutdown now cancels the side worker before stopping agents so an interrupted one-off answer stays pending rather than being recorded as failed. |
| `sessions.test.ts`: repository snapshots, staged Undo, Redo, and a new message making the Undo final | A | `agents-undo` runs an actual Git repository and a scripted Claude turn on both boxes. It checks a changed file and new file restored, unrelated edits and the real Git index unchanged, Redo, then a new message removing the undone transcript and starting a fresh native conversation. A second case covers a session working in a subfolder, changed ignore rules, and a nested repository. A separate exact patch test with a custom Git text converter and suppressed blank lines confirms the file’s own lines; a literal pathspec-looking file is removed by Undo and restored by Redo (both Mac binaries). |
| `sessions.test.ts`: Undo/Stop/file-keeping races, steering marks, cut-short turn recovery, legacy notes | A | A file operation holds only its conversation's admission and the resident waits for it before replacement; A held queue remains stopped through Undo and resumes exactly once only on Resume (both binaries). Steered-message snapshots are covered. A recently cut-short snapshot now closes its after-tree lazily before repair changes the transcript timestamp; an old one refuses Undo and leaves later edits alone (both binaries). |
| `carry-agents.test.ts` (both tests); `moves-lanes.test.js` and `moves-lanes-races.test.js`; Claude native conversation and memory move cases | A | The native chat lane is exercised by `moves`: a Codex rollout travels and resumes by its original ID, returns over the retired original, and keeps portable rows and origins; a Grok lane starts a new native conversation from the carried transcript, with a rewritten managed attachment; a Claude Code chat carries both native items and merges conflicting shared memory beside the destination's file; a second local session already using the same native conversation refuses placement without altering either original. All four cases pass on the reference and Rust. The Move confirmation fixture names all five reference makers and the Rust OpenCode native lane (its former engine place is removed). Rust units cover native discovery, portable records, hash refusal and file restoration; Bot movement and queued native path-only payloads are now covered below; The native move table below separates the rare races (B) from normal-use proofs. |
| Kuvo reviews and conversation handoff | C | Removed on purpose; only readers of old stored marks remain. |
| Approval Auto mode and reviewer | C | Auto postponed (user 11-25). Custom Auto model fallback lists are separate and remain in scope. |

The history cursor lives beside each account's native state in the same
`agent.json` slot as TypeScript. The sink gives adapters a prepared history
prefix after they know whether the native conversation resumed or started
over; the original prompt is the one projected into the transcript. This
keeps adapter protocols separate from the history renderer. The SQLite query
reads only rows after the cursor; a successful turn advances it to the known
final row ID before showing the idle row, without decoding its outputs again.
New ACP sessions checkpoint their native identity before the prompt even
when there are no instructions to save. Legacy slot migration records the
cursor before the next user row is written. Model names are resolved only
for the history actually read, with a bounded lookup per provider.

The existing legacy array page reader used to retain every message, including
pictures and tool outputs. It now keeps a bounded page window and does not
allocate unused rows after reaching an oldest-first page limit. Full history
when changing agents still reads the unseen rows; this is a further opportunity
for a bounded history-specific projection.

Library and artifact citation scanning now use the current `messages-v1.sqlite` artifacts
column and its WAL stamp rather than the obsolete database name or stale rollback array.
Legacy Insights reads just its own fields with serde, skipping unrelated tool bodies before
allocating them. The same narrow projection that writes new transcript rows filters its
selected data.


Child transcripts use a resident-owned writer per spawned call, with a stable
child ID from the parent, turn and native call (or the native session ID
when OpenCode already gives it one). The adapter projects a child's
frames separately rather than mixing its text into the parent's answer.
The activity handle owns cancellation and removal from the active list; a
completed child discards late writes. The parent tool retains its task and
child ID as it completes. This adds no native process for a spawned child. The Codex and Claude actors
keep their background children past the parent turn's end, routing the native
frames to the child writer rather than retaining a completed parent turn.


Repository snapshots keep a Git object store and index apart from the real
repository. Non-repository folders need no Git subprocess. File operations are
serialized per repository, and packing older objects doesn't prune saved trees.
Undo uses the saved changed-file list, restores ignore rules first, and skips
nested repositories and paths through links. A directory that would need to
be recursively removed to restore a file is refused if it still contains other
files, rather than discarding unrelated contents. Normal Undo and Redo are
tested through the resident, with a real Git index.

The snapshot is captured after the durable user row but before the native
prompt. It exposed a previously short interval where a queued input was
removed before that row existed. The selected input now remains in the saved
line until the writer has confirmed it; the five resulting queue confirmation
failures in the engine-sessions guard disappeared on rerun.

Custom subagent definitions are gathered on demand from the already-running
model service or the saved global configuration, without waking OpenCode.
The adapters publish native settings only when their definitions change. The
side-chat service has its own bounded, typed records and a change stream, with
one-off native generation for Claude and Codex; the parent session's turn
and transcript are not opened for writing.

### Native move detail (4.6, chat lane)

| Reference scenario | Class | Proof / remaining |
|---|---|---|
| `carry-agents.test.ts` — the agents' names and which have native files | A | Only Claude Code and Codex implement native inventory and placement. The move question distinguishes a native copy from a history-only agent; The Move confirmation case exercises all five reference makers and the native OpenCode start-over lane in Rust. |
| `carry-agents.test.ts` — native Codex rollout on its day, another day, archived or missing | A | `native_carry::tests::codex_rollout_can_be_on_its_day_another_day_or_archived`; also the actual native movement and return in `moves`. |
| `moves-lanes.test.js` — a bot's files/memory/native conversation and return; another managed account; a link inside or outside the bot; large bot; relay drop | A | The bot family, project refusal, internal relative link, native model alias and return pass on both boxes. The managed-to-personal Claude account remap, external-link refusal before holding, and 110 MB native payload with relay disconnect now pass on both binaries. |
| `moves-lanes.test.js` — Claude chat native files and shared memory | A | `a Claude Code chat carries its native files and merges shared memory beside existing memory`, both binaries. |
| `moves-lanes.test.js` — an already-present conversation is not replaced | A | Native identity collision with another local session and duplicate portable ID both refuse without altering either original (both binaries). |
| `moves-lanes.test.js` — path-only queued bytes | A | `a native conversation keeps its paused path-only queued attachment on the destination` passes on both boxes; actual bytes and resumed input are verified. |
| `moves-lanes-races.test.js` — changes after pack, repeated changes, receipt mismatch, interrupted relay, wrong proof | A | The native lane contributes its verified transcript and file digest to the existing ownership protocol and retry comparison. Portable records tampering is refused by a real store test. The 110 MB Claude native bot transcript and 150 memory-file fixture passes both Mac binaries, including mid-transfer relay disconnect and reconnect, final streaming SHA-256 and source retirement. A late native rollout write after packing also produces another offer carrying the new bytes on both binaries. Repeated concurrent mutations and mismatched proof are rare, covered at the shared protocol and store seams. |
| `moves-lanes-races.test.js` — a non-plain native item; a missing bridge | A | Native paths are enumerated as plain files and checked before packing; the capability is advertised only after the agent store is attached. The Claude native round-trip test also refuses a link inside the native task folder while keeping the original unchanged; both Mac binaries pass. The separate bridge no longer exists; the resident agent-source capability replaces that case (C). |
| `moves-lanes-races.test.js` — the move question, native return and source retention | A | The Grok confirmation says it starts over; Codex native return proves the original file stays until then. The native backup expiry fixture proves on both Mac binaries that only the new owner starts expiry, a departed native file is removed and shared memory and a local native file remain. The Codex round-trip case now restarts the source after the first destination reply and checks the exact retained backup clock; both Mac binaries pass. |
| `moves-lanes-races.test.js` — another local conversation already uses native files | A | `a move leaves another session's native conversation and the source untouched`, both binaries, including refusal reason. |
| `moves-lanes-races.test.js` — rollback after or during placement, a changed shared memory file stays | A | The destination keeps a typed list of its placements and their old files, and rollback uses the placed file's hash. Native store tests exercise restoration and memory collision; the full relay cancellation scenario remains. |
| `moves` — held prompt, command and queue writes on restart | A / C | The held native prompt and queue regression now uses a seeded Codex conversation and real resident restart. It initially returned 200 on Rust and now returns the same 409 as the reference. The old engine command passthrough was removed in 4.7, so its assertion is superseded. |

The peer worker asks the resident's own agent path for running state, queues and
records, without leasing OpenCode for a native conversation. It freezes the
whole discovered family before copying. Native lanes are named by the agent's
portable file names, hashed separately from the portable transcript, and
verified on arrival before the existing switch decision. On return, an unused
old native file can be replaced; its old bytes stay in the placement journal
until the switch. A local conversation still using that file refuses placement.
The portable transcript is streamed when packing: its hash is independent of
SQLite layout. An origin missing in an older row is filled in a bounded page
through the usual transcript projection, once per source computer.

### Transcript retirement and account close ordering

The Windows path-separator fix made five of the seven native move cases pass;
the remaining two arrived but could not retire the source. A live diagnostic
of the old binary identified the source resident itself holding the SQLite
transcript file (not the native agent or its holder), with the handle released
within about 160–220 ms. The old failure left the SQLite database, WAL and SHM
files behind. A one-off diagnostic rerun reproduced the Codex case.

All platforms now use one shared/exclusive transcript lease. History, header
activity, Insights, Library/artifacts, backup export and the move export hold
the shared lease for the SQLite connection's lifetime. Retirement drains those
readers under an exclusive lease before removing the tree; new readers cannot
open it while held. The lease files are runtime bookkeeping beside the session
folders, not part of a portable conversation or backup. Move rollback uses the
same retirement operation. A carry export opens its transcript read-only, not
with the writer's migration path. Windows' existing bounded sharing-error
retry also covers trees, for brief external file locks after the resident's
readers are gone.

Codex and ACP now close the particular native thread through their existing
actors before the carry inventory is captured. Ordinary deletion also closes
the conversation's native thread before retiring its records. The Codex
round-trip move now asserts the source's native unsubscribe; the assertion
passed on the reference and failed on the earlier Rust binary.

Exact macOS guard on local main c139ce56d plus this change: workspace check
(all targets), Bun check, engine-sessions 54/54, agents 12/12, agent-tools 4/4,
session reads 11/11, children 9/9, repository Undo 3/3, seven native move cases
7/7, Library transcript regression 1/1 and Insights transcript regressions 3/3.
The optimized native Windows rebuild at 8b83495a3 passed all seven native
move cases (7/7, no skips); both residents exited and the fixture was removed.
The direct storage regression passed (one test): an existing reader drains, and a new reader is refused while retirement holds exclusive access. A standalone Cargo build also found that kuvo_os had relied on other crates enabling Tokio’s macros; it now declares that dependency itself.

The real side-answer case, separate from the deterministic reference comparison,
passed on Mac on both Haiku 5.5 and GPT-6-Luna: the model read the exact codename
from a saved transcript, and the original rows compared equal; Claude
also kept no new native conversation transcript. The tests use only isolated
read-only copied sign-ins and, for Codex, its existing native model catalog. A
separate cold-catalog comparison (auth only) found 12 models on the reference
and zero on Rust; giving Rust the same native metadata cache produces the same
12 models. That cold picker gap belongs to the Codex catalog (4.4), not side
questions; the separate Codex catalog change (8139c701a) is now on main.

The native lane marker, digest, retained native inventory and remapped model
are typed fields rather than repeated lookups in the move journal's extension
map. The placement worker owns its lock through the final blocking disk write,
so cancelling its waiter cannot race rollback. When no attachment paths need
rewriting, placement keeps the portable transcript stream; rewritten rows are
consumed rather than cloned. A later improvement is the older transfer driver's
string-valued step field (`kuvo_peers/src/moves/driver.rs:3037` (`waiting_basis`) and
`:708` (`source_step`)): it is shared with the legacy transfer protocol, so making it a
version-compatible enum belongs with the broader transfer state cleanup.

### Child input, bot movement, and saved conversation reads

| Reference behavior | Class | Proof / remaining |
|---|---|---|
| `sessions.test.ts` native child input through Claude's parent | A | `agents-subagents`: the child keeps the user's input and parent receives one synthetic note with the child ID; the relay uses the maker's known task ID, kept with its native slot. |
| Codex child receives new user input after it has finished, same native thread | A | `agents-subagents`: direct input starts another native turn, retries by message ID are deduplicated, a third native turn can be stopped. |
| Claude child Stop actually reaches the child, parent unaffected | A | `agents-subagents`: native stop request and separate child idle row, parent still working. |
| Cursor task settings, carried history, child steps | A | `agents-subagents`: configured native role, history from a different agent, task delta, child tool link and eventual child finish. |
| `sessions.test.ts` Undo from steered message | A | `agents-undo`: repository tree before the steered user row is retained separately from the first message's tree. |
| `transcript-storage.test.ts`: older header without activity, preference rows aren't activity | A | `agents-session-reads`: last normal row supplies the timestamp, the preference doesn't, and legacy array remains unchanged. |
| `moves-lanes.test.js` bot native conversation, memory and workspace, return | A | `moves`: root and child native family, project-bot refusal, merged settings and shared memory, internal link, origin and retained source, round trip, concrete Claude model alias. |
| `moves-lanes.test.js` path-only paused queue | A | `moves`: actual attachment bytes in a native chat's paused line, rewritten managed path, resumed on destination. |

A resident owns one writer for each live native child. Explicit native Stop and
new input address the maker's task/thread, not a fabricated extra conversation.
The direct input capability and the parent-relay capability use distinct typed
commands. A child that already settled can't be reopened by the parent tool's
late completion frame. A child resumed by the parent itself, multi-level
child permissions and resident replacement still need proof.

Each active turn owns a shared set of accepted snapshot marks; its closing
step takes one after-tree for them all. The finishing state distinguishes
an already-ended native turn still committing its idle row and snapshots from
one still at work, so Undo can wait on that existing completion rather than
refusing. There is no new timer or duplicate repository capture.

Bot movement uses one typed subject for admission and displaying a native
family, a single portable manifest and the existing move decision. The
native model alias is concretized only during an explicit move, cached within
the move for each provider/model, and unchanged model files are not rewritten.

For older headers lacking activity, the read-only fallback asks SQLite only
for the last non-preference timestamp. It walks the legacy array in bounded
reverse blocks and parses only the timestamp fields of the needed rows. The
differential fixture `protocol/conformance/differential/continuity-read.mjs`
compares six request answers (parent/child headers and transcripts, side list
and thread), with all six matching after the legacy activity fix. Original
parent, child and side files compare equal; the full inventories differ because
the reference eagerly migrates legacy arrays and Rust leaves them in place,
and because of unrelated startup files. The beta layout 23 golden home
passes on both boxes (session header and existing SQLite transcript).

All eight cases in the preceding table pass against both binaries on Mac. The initial Rust Undo rerun under heavy load timed out waiting for the first Codex turn to start (before the steered snapshot was reached), and the immediate repeat passed 3/3. Seen once: `agents-undo`, “Undo from a steered message restores the repository as it was before that message”; the fixture now dumps the agent log and its last native messages on failure. The Mac shared guards were engine-sessions 54/54, agents 12/12 and agent-tools 4/4.

The full Mac moves run passed 76, with one previously declared skip; the
adapter guards passed Claude turns 60, Codex 97, Cursor 11, steering 12,
Grok 10 and Antigravity 15. The optimized musl WSL run (dev optimization
level 1, stripped symbols, no debug information) passed all 35 selected
cases: Undo 3, children 9, side questions 1, custom subagents 4, reads 11,
and native moves 7. Native Windows passed the same five agent areas (28
cases, including Undo 3), with the held-move write fence passing too. The
other six native move cases initially refused the attachment inventory:
`carry_records` used a native path join where the portable member reader
required slash-separated names. The reader now accepts a portable string,
not a native `Path`, at every caller, with a real-folder regression test.
Native Windows move re-verification remains pending. These platform runs
used the pre-8.2-merge checkpoint binary; the merged workspace check passed.

The merged Mac binary (with local main's selected-message durability change)
passed engine-sessions 54/54, agents 12/12, agent-tools 4/4, Undo 3/3,
children 9/9, custom definitions 4/4, side questions 1/1, and all seven
selected native moves. Seen once: `agents-session-reads`, “Claude Code
receives the previous agent's history once”, a second native turn after
restart failed before the stand-in received it, with the process-exited
log. The existing fixture dumps the prompts and log; the immediate rerun
passed the entire reads area, 11/11. Workspace check and Bun check passed.

### Branch, pending questions, record children and move edge cases

The next exact checkpoint includes local main 3b6c230ab. The reference and
Rust fixtures each passed session reads 13, side questions 2, Undo 8, children
10, custom definitions 4 and native moves 13. The merged Rust guards also
passed group moves 4/4, engine-sessions 54/54, agents 12/12 and agent-tools
4/4. The workspace check (all test targets) and Bun check passed.

- Direct Codex child Stop formerly could reach the inbox between sending
  `turn/start` to Codex and registering the child writer. The child command is
  now enqueued before accepting the prompt; waiting for the native answer
  stays asynchronous. Stop orders itself behind that command and resolves the
  native child even before the background row appears. The full child area
  and an isolated repeat passed.
- Undo now preserves an explicitly sent message accepted during the stopped
  turn's blocked after-tree capture. One durable line write holds its selected
  message until the old turn is fully committed. The repository snapshot
  test waits on the actual Git operation, not a simulated idle row. A
  separate case restores a link and plain file replaced by folders on Undo
  and then reapplies the folder tree on Redo; lexical scope is checked before
  physical path traversal, and actual file operations recheck the path after
  removing the replaced node. Both cases failed on the earlier Rust binary
  and pass on both boxes.
- The native move collision test once received the cold-start ownership fence
  rather than the intended destination collision refusal. The fixture now
  waits for local ownership as well as peer availability, then requires a
  collision refusal and both original copies to remain unchanged. The
  isolated repeat passed on both binaries. The other twelve native cases
  passed together, including the 100 MiB disconnect, retained backup expiry,
  managed account remap and a rollout written after the first packing.
- The record-only Antigravity child reader pairs native tasks with their
  projected steps on the parent's existing record deadline, using typed
  statuses; an asked-for but unstarted task has no child row. Child writers
  across resident replacement and recovery of background children remain open.

### Native children through a resident replacement, retained pictures

The Codex and Claude native adapter actors checkpoint each live child's
logical turn, earliest replay position and native identity in their existing
holder records. A replacement reopens the same writer before releasing replay;
the old resident detaches its writer but does not record a spurious idle row.
The same background activity handle used by a newly started child owns the
restored child's lifetime. Antigravity uses its native records instead of a
message-stream checkpoint: its parent's seen records and pending tasks, each
child's recorded position, and its active boundary are preserved. No new
child process or idle timer is needed.

Five Rust-to-Rust keeper scenarios pass on Mac: active parent and child for
Codex and Claude, a background child outliving its parent for each, and
Antigravity record children through a replacement. All five failed on the
previous Rust binary. Each checks the original child identity and a single
completed turn. TS-to-Rust adoption is deliberately not required; an actual
release switch is exercised by the Rust keeper.

The reference and Rust both pass the failed Claude parent relay scenario:
when the native SendMessage result does not confirm forwarding, the child
gets a notice instead of an implied delivery. The matching success case
confirms no notice is written when forwarding succeeds. It uses the native
result, not whether the parent happened to finish successfully.

Legacy picture rows now retain inline bytes as content-addressed attachments
when opened for migration; the legacy rollback array is normalized only when
an inline picture was externalized. The next turn changes only new rows, as
checked by a SQLite update trigger on an existing message. This case passes
on both binaries and failed on the previous Rust binary. The picture
projection does not create an optional tool state on a non-tool content part
(the Codex legacy citation regression exposed exactly that difference).

The direct storage suite passes all eight cases. The isolated listing probe
creates 64 legacy conversations with 2 MiB pictures each (128 MiB total),
reads the headers without migrating them and grows RSS by 3 MiB on Mac.

The exact Mac workspace check (all test targets) and Bun check passed. The
final Rust binary passed engine-sessions 54/54, agents 12/12, agent-tools 4/4,
session reads 13/13, Codex 101/101, and the retained-picture case. The preceding
full run (before the isolated optional-state correction) also passed side
questions 2, Undo 8, children 11, custom definitions 4, native moves 13, group
moves 4, Claude 22 and 61 turns, Antigravity 16, Grok 10, Cursor 11, and steering
12. The previously failing Codex citation case passes in isolation and in the
full final Codex area. These holder and storage changes still need the
optimized Windows and WSL reruns.


### Parent and child permissions, native own turns

Native child operations share the resident’s ask registry with the parent:
requests still belong to the logical child turn but appear on the parent’s
permission surface. The child role’s policy is evaluated beneath the parent
session’s rules, including on native threads restored after an update. The
same remembered-approval watch is used by parent and children; the keeper
saves and restores it (and pending child request keys) even when the parent
is idle. A background child that asks after the parent’s answer, and the
Codex keeper case with one remembered approval and a different pending
request, both pass on Mac. The latter failed on the previous Rust binary
when the child asked again for a command already allowed before replacement.

Native Claude SendMessage and Codex sendInput resume the original child’s
writer rather than create another conversation. Nested Claude Agents write
under their immediate parent. When an idle parent’s last turn is still
committing its final files, Stop also reaches a still-working descendant.
Native turns begun independently of the resident now use the normal typed
start-cancellation and repository snapshot path. A turn arriving during Undo
or while Undo is staged is refused without making Undo final; Stop during
its initial repository capture cancels it before native adoption. All three
own-turn cases pass on both Mac binaries, as do the child resume, nested,
parent-Stop and custom-tool-policy cases.

Two additional model-configuration cases pass on both Mac binaries: Codex
keeps the configured role while omitting a foreign default model; Cursor
uses only its own models and reloads role configuration on a subsequent
turn. The native rename/archive routes are fenced through the move hold and
accepted on the destination. The extended native retention test verifies that
unshared bot transcript, side directory, memory and trash expire after the
new owner runs, without removing another conversation’s native and shared
memory files. Both tests pass on the frozen reference and Rust.


The exact child checkpoint also passes the full Mac areas: children 17,
custom definitions 7, Undo 11, session reads 13, side questions 2, Codex
102, Claude routes 22 and turns 61, steering 12, native moves 15 and group
moves 4, engine-sessions 54, agents 12 and agent-tools 4 (no failures).
The workspace check and Bun check are clean. The cross-platform
holder/child cases and remaining Custom Auto runtime are still open.


### Custom Auto, carrying the native attempt and its repository marks

A Custom Auto model list runs inside one logical conversation turn. Each
native attempt has an ordinary thread, permission port and its own native
request ID; the owner keeps a single transcript writer, Stop token and
before/after repository snapshot. A late steer receipt belongs to the
attempt it was sent to, never to the next maker. The previous maker's terminal
message is acknowledged before a subsequent native attempt is opened. The
keeper's optional Auto checkpoint records the selected list, tried model
keys and actual native model; the replacement resumes that exact native
turn and knows which later choice to make if it reaches a limit. The portable
user row stays as it was. A native maker that took that user message is told
to continue; a maker that turned it away gets the message and instructions
again. A different maker sees the intervening work.

Account and model limits use typed scopes, an actual reset when present,
three minutes for a short request limit or half an hour when its reset was
not known. The list keeps provider order, folds resolved aliases (not an
unresolved guess), and checks account/model availability when a choice is
needed. OpenCode's choices use its existing provider-qualified stored list;
this does not start OpenCode or alter the picker. The limit-time parser
and reset-time label are shared with the queue, replacing separate parsers
in the native adapters. Changes to a conversation's remembered holds are
written only when they change. An explicit maker clears the old Auto marks.
The approval mode called Auto was postponed (user 11-25); none of this
restores that approval mode.

On the Mac, all 31 session-read cases pass on both binaries, including
provider and model fallback, missing/signed-out makers, explicit refusal,
short and known limits, aliases, all-held and exhausted lists, return to a
later available model, Stop, compaction on the actual last maker, and
carry on all six makers (OpenCode's pinned-server case is separate). The
Rust keeper Auto case passes: the original native Codex process is taken
up and a subsequent limit goes on to Grok, with one portable user and idle
row. A real two-file repository fixture changes files during two distinct
native attempts, then Undo and Redo restore both from one turn mark on both
binaries. The failed-summary continuation and the two native move alias
fallback cases also pass on both binaries. The direct Rust Auto store tests (2/2) and the shared reset-label test (1/1) passed.

A native process exit before an accepted message formerly advanced the
history cursor as if the message had been taken. The new case confirms that
Claude receives the missed request in its next native conversation (earlier
Rust failed). A maker that already saw its message and was stopped by the
user still gets only the next request. A native turn begun independently of
the resident uses its maker's actual last model (the selected header may
have changed), without claiming to have seen the intervening maker's history.
The narrow model lookup uses the existing transcript lease and indexed
projection rather than a full transcript scan.

The child cases now also exercise a foreground Claude child moving to the
background (including when only its launch result says so), refusal of a
message to Explore, Codex's actual model and native task name in its child
row, and the difference between Cursor's requested and actual child model
when Stop closes its tool. These cases passed both Mac binaries. The combined
Claude background command/child/monitor regression initially exposed a
missing native Stop path: the resident stopped the command and canceled the
child's writer, but never sent the other two native task Stop requests.
The stand-in now reports the remaining tasks rather than an empty list when
one stops. The resident's background-stop route uses the same native child
Stop seam as the parent and the existing projected helper set for other
native tasks; the combined case and five other child Stop cases pass on both Mac binaries.


### OpenCode native children and the Custom Auto keeper

OpenCode's durable child ID is also the portable child ID. A native
`session.created` says its parent; the parent's `session.tool.progress`
then identifies the actual native child and call before the child runs.
The listener uses that relationship rather than guessing from a count of
active calls. It uses the same serialized child writer as the other
adapters. If the relationship is learned after child frames, the listener
reads the child's durable messages once using the existing replay projection.
The live Stop request goes to that native child's interrupt route, not
to the parent. This avoids a duplicate legacy database row beside the
portable one. The pinned OpenCode regression checks exactly one listed
child, native interruption, and the parent's subsequent answer.

When preparing a replacement, the existing OpenCode listener channel also
provides a reversible handover boundary: save the parent and child IDs,
detach their writers without ending their turns, leave the old sink open
until the old resident exits. The successor replays the native records into
the same logical child and parent, re-asks any open native requests and
continues the actual model attempt in Custom Auto. No new process or polling
timer is used. The exact narrow Mac run passed the three pinned OpenCode
scenarios on both binaries and the Rust-only live parent/child keeper
scenario. Direct Codex child input during its turn, resume of its same
native ID after restart and both missing/false input-capability refusals
also passed both binaries.

A separate Claude regression proves a child sent off during an earlier
turn continues to write after a subsequent parent turn is stopped. The
frozen TypeScript bridge stand-in lost this child on the later Stop; the
original direct Claude case passed, as did the Rust binary regression.
The binary test notes that difference rather than counting a reference
pass it did not have. The settings stand-in now includes the built-in
engine agents even when there are no custom roles: a truly empty agent
list means a folder hasn't loaded. With that fixture corrected, removing
Cursor's custom roles passes on both Mac binaries.

### Final continuity checks (Mac; cross-platform rerun under way)

The exact Mac binary before the final finishing-order correction passed
`agents-subagents` 29, `agents-custom-subagents` 7, `agents-undo` 12,
`agents-session-reads` 31, `agents-side-questions` 2, `agents-codex` 103,
`agents-claude` 22, `agents-steering` 12, `agents-antigravity` 16,
`agents-grok` 10, `agents-cursor` 11, pinned `agents-opencode` 20,
`agents-opencode-history` 4, `agents-opencode-models` 9,
`agents-opencode-updates` 2, `agents-updates` 13 (one declared skip),
`agents-idle` 9 and `agents-bots` 2. The full `moves` area passed 86
cases (one dual-binary comparison skip), group moves 4, engine-sessions 54,
agents 12 and agent-tools 4. The direct storage suite passed 9/9, including
legacy additive stamping and a byte-identical future header refused for
read, replace, update and delete. `stored-formats` passed 4/4 on both
binaries and the original direct reference storage cases passed 2/2.

The final two additional child scenarios pass on Mac: a Codex child is
closed as interrupted when the resident stops for good (both binaries);
a Claude child's first words and native permission still belong to it
after the parent ends (Rust and the original direct reference case; the
frozen bridge stand-in refuses the idle-parent request). The latter checks
permitted Read, an Ask on the parent, a denied command and refusal of a
stray request after the child closes. A real OpenCode Go Custom Auto turn
on DeepSeek v4.1 Flash also passed, with the portable Auto selection and
actual model recorded, and no OpenCode process left. The original key was
unchanged and the scratch copy removed. An earlier fixture used `id` for
a list entry instead of `modelID`; it was refused before any model request.

The initial Claude turn suite showed two failures. The fixture process
once returned 127 rather than its scripted 1 (the stderr test passed its
single isolated rerun). The pending-start Stop case reproduced on Mac
and WSL: the cancellation had already led to an interrupted row, but the
public request saw `Finishing` rather than `Done` and returned 404. The
same logical turn's existing completion is now awaited when that boundary
is reached. WSL also exposed the brief interval with two Codex commands
listed: the foreground entry must be removed before a native attempt's
idle row (the actual background terminal is already listed). This is now
one terminal-boundary operation, before saving the idle row, including
before Auto switches to another attempt. The corrected Mac check passed all 61 Claude turns, all eight Codex
background-command cases, children 31, reads 31, Undo 12, steering 12,
OpenCode 20, idle 9, Claude 22, Antigravity 16, Grok 10, Cursor 11,
updates 13, custom roles 7, side questions 2, engine-sessions 54,
agents 12 and agent-tools 4. The separate Codex holder test `an app-server
its resident left as it was starting, never initialized, is stopped by the
next rather than taken up` saw a local socket owner once and passed its
isolated rerun (with the existing fixture log dump). The native bot-family
move fixture first saw a destination that had not reached the public
move view yet; its setup now waits for that view on Rust rather than only
the peer-record file, and the case passed on both Mac binaries. The last
fixture smoke also passed the two pinned OpenCode child cases and Grok
app cards.

The first optimized cross-platform build passed the full 4.6-specific
WSL areas (including pinned OpenCode 20, children 29, reads 31, Undo 12,
side 2, custom roles 7) and native Windows children 31, reads 31, Undo 8 (four Unix-only fixture
skips), side 2, custom 7. Native moves passed 17/17 on each platform. The first
WSL broader run had the four diagnosed terminal-order failures and the
unchanged project-list timeout from the idle row. Native Windows had the
pending-start Stop failure, a Grok card timeout, the OpenCode live-child
list timeout followed by same-fixture location refusals, an OpenCode
keeper cleanup refusal, the pre-existing project-list timeout, and two
large holder-journal assertions. The child keeper fixture now waits for
normal keeper shutdown before the fallback stop and dumps the exact
fixture processes on cleanup failure, and the child Stop case dumps the
portable list and native messages if its child doesn't appear.

The corrected optimized run confirms the terminal-order fixes: WSL passed
387, failed only the known project-page timeout (no skips) across 15
areas; Claude turns 61, Codex 103 (including the eight foreground/background
terminal cases), children 31, reads 31, Undo 12, steering 12, pinned OpenCode
20 and update 2 all passed. Native Windows passed 374, six failures, five
declared skips across the same areas; Claude turns 60 applicable, Codex 103,
children 31, reads 31, steering 12, idle 9 and holders 12 passed. Both native
large-journal cases (`a complete replay outside the journal leaves the
original controller attached`, `a pinned turn replays more than four
megabytes without dropping any lines`) passed their one rerun; the test
now dumps bounded line and journal prefix/suffix/size on failure. The
native move subset also passed 17/17 again. A WSL move fixture once
observed the carried old idle before the destination's new reply; it now
waits for an assistant and idle after `msg_second` rather than any idle.

The native OpenCode list gap reproduced with the new diagnostics: the
native child was busy and the portable parent already had the exact native
child ID in its running tool metadata, but the public list kept the previous
cursor for 30 seconds. The keeper also had a live parent but no child in
the list. The same suite's later location cases passed after fixture cleanup.
Grok's repeated native card timeout was specifically waiting for the command
card to leave the asks event stream, which follows list changes. The list
owner in 4.7 found the shared cause: own lock/draft filenames were counted
as conversation changes, and the biased select starved completed list reads.
The standalone list correction (`8a0ab39c2`, merged as `df0853f42`)
fixes both native OpenCode child cases, Grok's card removal and the native
project-page guard. No additional child mapping or polling timer was
introduced here. On the final optimized build, native OpenCode passed
20/20, Grok 10/10; the shared session list and project guards passed.
Two fixture cases needed correction on that same executable:

- `a recent interrupted snapshot can be undone, but an old one leaves later edits alone`:
  the failure dump showed a successful end and a freshly finished snapshot
  after the artificial interruption. Windows' hard resident stop left a
  Claude holder available for replay. The fixture now stops its own holders
  before replacing the saved transcript; the native case passed twice,
  and passes on both Mac binaries.
- `Steer releases only one held message and starts a saved draft when selected`:
  native Stop had already settled, so Steer took Send Now's unpaused path,
  as in the reference. The fixture now holds the queue during a turn with
  an explicit completion gate and releases that turn only after the active
  Steer assertion. This preserves the pause and remaining held item check
  without racing Stop; the native and Mac reruns pass.

Final native checks: OpenCode 20, Grok 10, Undo 8 applicable (four Unix-only
fixture skips), engine-sessions 54, all green with the two corrected fixture
reruns. WSL's Codex native move passed with the destination-reply fixture
correction; the earlier 17-case move subset passed on both platforms. The
previous WSL project-page timeout was not rerun on WSL in this targeted
pass; the shared list correction is confirmed on native and Mac. The
original native OpenCode mid-tool update teardown belongs to 4.7 and has
its own fixture correction there.

On Mac, the final merged binary passed 145/145 targeted cases
(engine-sessions 54, agents 12, agent-tools 4, OpenCode 20, Grok 10,
children 31, Undo 12 and the two native move guards), followed by the
two corrected fixture cases above. Workspace check with all test targets
and the TypeScript type checks are clean. The optimized native and static
musl builds used dev opt-level 1, no debug information, stripped symbols
and no incremental build. Both PC jobs left no fixture processes or homes.

Size from the local `067614bfa` base, excluding tests and indentation:
TypeScript replaced 6,325 lines / 314,425 characters; Rust added net
14,320 lines / 352,036 characters (1.12× the reference character count,
excluding the separate shared list correction).

### Source-case inventory (4.6)

Base: local `067614bfa`. **A 140; B 12; C 9** (count the two native rename/archive variants separately). Each source line names a test at that revision. A = normal-use case proved by the named scenario or direct shared-store test; B = later (rare); C = removed or superseded. The surrounding adapter, settings and upgrade rows cover the rest of those suites; this inventory counts the conversation-continuity cases, not their unrelated tests. Rust-to-Rust keeper cases are additional proofs, not TypeScript source cases.

**`box/test/agents/subagents.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 23 | "only the tools a subagent may never use are taken away; one it may use for some things stays, to be asked about" | A | custom_subagents::only_entirely_disallowed_tools_are_removed (partial and Ask included) |
| 30 | "a model goes to the agent that runs it, from any of its accounts; Antigravity's as Flash or Pro" | A | custom_subagents::models_belong_to_their_makers (account suffix, foreign model, AGY tier) |
| 44 | "Codex: names made into roles it takes, one each, and one that may run no commands has no shell" | A | agents-custom-subagents: Codex role files and denied shell |
| 56 | "the coding agents' providers are those the bridge has" | C | Separate provider string set eliminated: typed Provider/AgentKind parser shared with custom-role model ownership |
| 60 | "get the model unless they have their own or are turned off; none for one the engine can't run, or a model that isn't one" | A | custom_subagents::opencode_models_dont_override_explicit_or_disabled_agents |

**`box/test/agents/carry-agents.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 17 | "it goes for each agent that carries one, and starts over for each that doesn't, named as the bridge names it" | A | moves: native Move confirmation names all applicable makers (five frozen reference, six Rust) |
| 50 | "under the day it was made, another day, or archived, and none when it's gone" | A | native_carry::tests::codex_rollout_can_be_on_its_day_another_day_or_archived; moves native return |

**`box/test/agents/keywords.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 99 | "is answered from the conversation's own context, kept in its list, and the conversation is told nothing" | A | agents-side-questions: answer with own transcript, no parent writes |
| 116 | "a follow-up follows on from its side thread; a new one starts afresh; a thread goes whole" | A | agents-side-questions: independent followups and restart, latest-first ordering |
| 140 | "its side threads are the box's to group, the latest first: a follow-up joins its thread, and their events say each change as it lands" | A | agents-side-questions: thread event stream and latest-first persisted rows |
| 206 | "a follow-up asked while the one before it is answered (from another client) still sees it" | A | agents-side-questions: pending answer and next followup uses prior context |
| 219 | "asked on another model, with a text file, is answered there with both; a picture is refused" | A | agents-side-questions: text attachment and allowed same-maker/Custom Auto selection, refuses foreign explicit maker |
| 245 | "asked with a picture, is answered in a turn of its own that sees it, with the conversation, and nothing of it kept" | C | Engine-owned temporary picture conversation cut; agent side questions refuse pictures |
| 270 | "about a coding agent's conversation is answered with the conversation in the question" | A | agents-side-questions: transcript in prompt |
| 280 | "waiting as the box stopped is answered once it's back; routes say what can't be" | A | agents-side-questions: saved answering row resumes once |
| 311 | "has the words before the message, and says where it came from, on the engine and with the coding agents alike" | A | agents-session-reads: branch copies earlier rows only |
| 322 | "a branch of a pinned, handed-off conversation came from that one, and starts unpinned" | A | agents-session-reads: branch omits pin/archive, keeps lineage |
| 329 | "a branch of a session an agent started came from the one it's branched from, and opens nowhere by itself" | A | agents-session-reads: branch omits startedBy |
| 336 | "a subagent's, a message that isn't there, and no message at all are turned away" | A | agents-session-reads: branch refuses inappropriate children or missing IDs |
| 348 | "takes its side questions with it" | A | agents-side-questions: parent deletion removes its side threads |
| 359 | "while the box was stopped, they go once it's back" | A | agents-side-questions: orphan thread pruning |

**`box/bridge-tests/moves-lanes.test.js`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 345 | "a Claude Code bot moves with its conversation and memory, and comes back the same" | A | moves: bot workspace, native conversation, memory and return |
| 409 | "a Claude Code chat moves, and what the other computer's chats remember stays beside what came" | A | moves: Claude chat shared memory |
| 427 | "a chat whose conversation is there already doesn't go, and the one there is left as it was" | A | moves: duplicate portable ID refused, both originals retained |
| 437 | "a bot on a second account goes to a computer without that account: it says which account it uses there, and runs on it with its conversation" | A | moves: managed Claude account remap to available personal account |
| 458 | "a link out of a bot's folder is found before anything goes: it says which, and the bot stays as it was" | A | moves: native bot move refusal for external link, no outside file changed |
| 473 | "a link within a bot's folder goes with it, still a link to the same file" | A | moves: native bot round trip preserves internal relative link |
| 488 | "a bot of more than 100 MB goes whole over the relay" | A | moves: 100 MiB bot after relay disconnect, portable transcript and native records |
| 501 | "the relay dropped as it's sent: it goes on from where it was, whole" | A | moves: native bot >100 MiB resumes after its relay disconnect |
| 517 | "a native lane carries path-only queued bytes to a fresh destination" | A | moves: paused path-only native payload |

**`box/bridge-tests/moves-lanes-races.test.js`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 199 | "written after it was packed (a wake-up, a letter): it's noticed, and it all goes again with that in it" | A | moves: native rollout written after packing is offered again with changed bytes; exact same late file mutation as reference wake/letter scenario |
| 225 | `${what} as it goes: it goes again, as it is now` (rename and archive) | C | Old engine direct rename/archive while held replaced by current ownership fence: native client routes refuse during hold then succeed on destination (both binaries) |
| 247 | "written to again and again: it stays where it is, as it was" | B | Repeated concurrent mutations; shared move case exercises three offers |
| 270 | "what's in place there isn't what was sent: taken back, and nothing's let go here" | B | Native receipt mismatch; store hash refusal and shared receipt failure prove seams |
| 287 | "the other computer quiet for good as it's sent: taken back, nothing half done here" | B | Permanent peer silence while sending; shared move protocol |
| 306 | "what came doesn't match what it says it is: nothing's placed, and what was there stays" | B | Destination proof mismatch; native store hash test covers proof |
| 337 | "a conversation with something in it that isn't a plain file can't be packed: it's said so, and it stays" | A | moves: Claude chat refuses nonplain native task file elsewhere, both original and outside retained; same native inventory for bot |
| 348 | "asked where it can go, a bot with a coding agent says its agent's copy of its conversation stays here" | A | moves: native confirmation for a coding agent |
| 354 | "asked where it can go, a bot on Grok says Grok starts a new conversation there, its own staying here" | A | moves: Grok confirmation starts new native conversation |
| 360 | "a bot on Codex goes with its thread's rollout, kept here as the way back until a week after it ran there, and comes back to where Codex finds it" | A | moves: native Codex return, first run and retention clock, backup expiry |
| 384 | "a bridge that isn't running says why" | C | Separate bridge process is gone; unavailable resident agent source controls move capability |
| 418 | "what a move left of a Claude Code bot goes a week after it ran there: its conversation and memory, never a session it started" | A | moves: unshared bot native transcript, side directory, memory and trash expire after new owner reports run; another local native and shared memory retained, both binaries |
| 440 | "a memory folder a session it started still uses stays when the rest of what it left goes" | A | moves: retained shared memory and native files |
| 452 | "what a move left is never removed once the conversation runs here again, whatever went wrong as it came back" | B | Source returns during interrupted cleanup; typed journal restoration proof partial |
| 483 | "what comes never takes the place of a conversation a session here is on" | A | moves: another session using native conversation refuses placement |
| 494 | "taken back after it was placed: what it made goes, but a memory something here wrote to since stays" | B | Native rollback after insertion; typed restoration and hash test but full relay fixture remains |
| 513 | "taken back while it's still being placed: none of it stays here" | B | Native cancellation during placement; owned blocking guard covers ordering, full fixture remains |

**`box/test/agents/sessions.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 713 | "a conversation in Auto asks before its commands while the box's sandbox is off, goes on its own once it's on again, and asks while its agent runs outside it" | C | Auto postponed (user 11-25) |
| 1433 | "a conversation the agent couldn't pick up again is handed all that came before" | A | agents-session-reads: missing Codex thread receives transcript |
| 1446 | "undo puts the files back and hides the turn; redo brings them back; the next message makes it final" | A | agents-undo: Undo/Redo/final on next prompt |
| 1491 | "is the files' own lines, whatever your git settings say about blank lines or converting files to text" | A | agents-undo: exact Git lines despite textconv/blank rules |
| 1654 | "a text file sent partway goes in the message, as for one that starts a turn" | A | agents-steering: text attachment during native turn |
| 1723 | "a message the agent never got to is handed to it with the next one" | A | agents-session-reads: Claude missed steer reaches next native prompt |
| 1782 | "only what the turn changed goes back: your own edits and new files stay" | A | agents-undo: unrelated changes preserved |
| 1803 | "undo from a message sent partway puts back what its turn changed after it" | A | agents-undo: steered snapshot |
| 1830 | "a repository inside the project (a submodule, a clone) is never touched" | A | agents-undo: nested repo |
| 1857 | "files the ignore rules left out stay when the turn changed those rules" | A | agents-undo: ignored files |
| 1879 | "a turn cut short (a quit) can still be undone, and the messages before it" | A | agents-undo: recent interrupted snapshot resolves after restart |
| 1906 | "a file it made whose name looks like git's pathspec magic goes with the undo" | A | agents-undo: literal pathspec-looking filename Undo/Redo |
| 1920 | "in a subfolder, a file the top folder's rules left out stays, though the agent changed those rules" | A | agents-undo: repository subfolder |
| 1936 | "a turn cut short long ago (the app was closed) isn't undone through: your edits since stay" | A | agents-undo: old interrupted snapshot refuses and preserves later edits |
| 1966 | "a turn the agent begins on its own while Undo is being staged is turned away, and the undo stays" | A | agents-undo: native own turn refused during and after staged Undo, both binaries |
| 1989 | "Stop before a turn the agent began on its own is taken stops that too" | A | agents-undo: Stop before native own turn adoption cancels repository capture, both binaries |
| 2004 | "Undo doesn't start what was waiting, so it isn't made final at once" | A | agents-undo: held queue stays stopped until Resume |
| 2028 | "a message sent while the stopped turn's files are being kept goes once that's done" | A | agents-undo: explicit prompt during stopped finishing capture retained |
| 2054 | "an Undo that fails partway puts the files back as they were, and stages nothing" | B | Undo failing partway restoration; separate fixture remains |
| 2089 | "never deletes through a link the agent replaced" | A | agents-undo: file/link replaced by folders Undo then Redo |
| 2109 | "another session's work in the same project stays" | A | agents-undo: unrelated edits and new files preserved; same shared repository |
| 2127 | "a file that became a folder goes back" | A | agents-undo: file replaced by folder Undo/Redo |
| 2145 | "in a subfolder, the repository's ignore rules hold: what it ignores is left alone" | A | agents-undo: subfolder, ignored files, nested repositories preserved |
| 2164 | "a subagent's work is told in a session of its own under the conversation, linked from its step" | A | agents-subagents: child own transcript and parent link |
| 2286 | "Antigravity's subagents, from its own record: a row and a session each, with their steps" | A | agents-subagents: two AGY record children each own steps and requested model |
| 2353 | "Antigravity's subagents it didn't start (you said no) get no rows" | A | agents-subagents: unstarted/refused AGY native task has no row |
| 2372 | "a subagent still at work when the turn is stopped is stopped with it" | A | agents-subagents: Stop on working parent closes linked foreground child |
| 2395 | "a subagent in the background: what it asked goes when it ends, and Stop in its session stops it" | A | agents-subagents: unanswered child approval declines on native completion and idle child Stop |
| 2428 | "a subagent in the background counts for its session after its turn, until it ends or the session's work is stopped" | A | agents-subagents: background children after parent answer |
| 2452 | "a subagent at work when the bridge stops ends with it" | A | Rust keeper: active/background children preserve logical turn across replacement |
| 2471 | "a conversation from the engine carries on here, its first agent handed all of it" | C | Engine conversation place removed; native OpenCode import reads old history |
| 2495 | "the next agent gets what it hasn't seen, and the first only what came since" | A | agents-session-reads: intervening turns only |
| 2520 | "an agent you stopped isn't told it was stopped, as if by another" | A | agents-session-reads: same maker stopped by user sees only next prompt |
| 2533 | "an agent whose run broke is told what it missed" | A | agents-session-reads: broken Claude process with no accepted prompt preserves missed history |
| 2551 | "a new session from a message: what came before, handed over" | A | agents-session-reads: branch copy and fresh native history |
| 2569 | "a model of the same agent needs no handover" | A | agents-session-reads: same agent model switch no repeated history |
| 2580 | "a session from before keeps its agent's conversation" | A | saved_sessions legacy vendor state migration |
| 2600 | "a turn an agent begins on its own doesn't count as its having seen what it missed" | A | agents-session-reads: earlier maker own turn does not advance missed-history cursor |
| 2616 | "switching models mid-turn goes on with the new one" | A | agents-session-reads: switching selected maker queues one synthetic note next, not old native agent |
| 2641 | "a model's limit skips that model; the next in the list goes on with what it did" | A | agents-session-reads: same-maker model limit, cross-maker provider limit and partial transcript |
| 2668 | "back on the first model once its limit resets, and the session says so" | A | agents-session-reads: explicit expiration returns to first available model with notice |
| 2700 | "what it says of each model names it as its agent lists it, one named by another id it's known by too" | A | agents-session-reads: alias resolved to actual Claude display name, provider and model limit notices |
| 2720 | "a list naming a model twice, by its own id and another it's known by, has it once: listed, and run" | A | agents-session-reads: resolved alias folded; held model not tried at alternate effort |
| 2742 | "a list saved as it was shown keeps an entry on another id its model is known by, which goes on following that" | A | agents-session-reads: saved alias retained when displayed list saved back |
| 2759 | "before its agent has said what an id stands for, the list is as it was kept: no guess" | A | custom_auto.rs direct real list fold: unresolved alias retained; resolved alias deduped |
| 2766 | "on the fourth with three at their limits: the second, once it resets, though the first is still held" | A | agents-session-reads: fourth model with three persisted holds; second resets first |
| 2796 | "a model that couldn't take your message: the next of that agent's gets the message itself" | A | agents-session-reads: unaccepted Codex message goes original to next native model |
| 2812 | "not \"back on\" a model after a message on it you picked yourself" | A | agents-session-reads: explicit choice clears remembered Auto-held marks, no wrong return notice |
| 2836 | "a model you picked that couldn't take your message: the next gets it, not just what came after" | A | agents-session-reads: explicit Codex model refusal, next model gets first request |
| 2849 | "an ACP agent that turned a message away gets the app's instructions with the next" | A | agents-session-reads: ACP refused Auto attempt repeats original instructions and message |
| 2921 | "an agent that can't start passes to the next model" | A | agents-session-reads: actual Codex initialize refused, next maker receives prompt |
| 2937 | "an account's limit skips all of its models" | A | agents-session-reads: provider quota skips second model of same account |
| 2952 | "all at their limits: it says so, and says when the first resets" | A | agents-session-reads: all held initially, and all hit during one turn, first known reset |
| 2976 | "a signed-out agent is skipped" | A | agents-session-reads: signed-out skips, ordinary failure not held next turn |
| 2989 | "interleaved providers and models, in your order" | A | agents-session-reads: interleaved provider list actual attempts in order |
| 3007 | "Stop during Auto stops, and goes no further down the list" | A | agents-session-reads: Stop never advances the list |
| 3022 | "another model of the same agent carries on, without your message again" | A | agents-session-reads: same native thread carries on without repeating accepted request |
| 3038 | "a model that fails is passed by, also one that did some of it" | A | agents-session-reads: ordinary failure retries next; partial work across model limit |
| 3067 | "a short rate limit is held a few minutes" | A | agents-session-reads: native short rate limit held 3 minutes, known reset overrides |
| 3074 | "a limit hit while its file can't be written (a full disk) is still held, and stops nothing" | B | Auto limit held if disk write fails; rare |
| 3089 | "an empty list can't be picked" | A | agents-session-reads: empty Auto list rejected on creation |
| 3093 | "limits are kept, and go when their time has" | A | custom_auto.rs real persistent store: scope-specific holds, past reset unknown, reload, expiry and clear |
| 3107 | "is ended as stopped when it starts again" | A | existing repair closes unfinished row |
| 3131 | "a summary its agent was making by itself isn't left under way" | A | existing repair closes unfinished compaction |
| 3225 | "a turn the agent begins on its own while Undo puts the files back is turned away once it's staged; a message sent meanwhile goes after" | A | agents-undo: own turn during Git Undo refused; staged Undo stays |
| 3289 | "Stop while the last turn's files are kept turns away a turn the agent began on its own meanwhile" | A | agents-undo: own turn before start capture Stop, explicit cancellation before adoption |
| 3309 | "a turn's end is followed by word that the session is free once its files are kept, for a box's queue to go on" | A | agents-undo: idle after snapshot and typed Finishing |
| 3459 | "Send Now while the stopped turn's files are kept starts the message you picked once they are" | A | agents-undo: explicit send during closing after-tree goes once |
| 3511 | "Undo while the files are still being kept waits for them, then takes back what the turn changed" | A | agents-undo: typed finishing wait, earlier WSL optimized proof |
| 3638 | "with an undo staged it says why not: the next message would throw the summary away with it" | A | agents-undo: summary refused while Undo staged with same reason |
| 3719 | "a failed summary shows why, and what the agent hadn't seen still reaches it" | A | agents-claude-turns: failed summary reason and next native message unchanged |
| 3746 | "nothing to summarize yet: a new conversation, and an agent that hasn't started on it" | A | agents-claude-turns: seen cursor required for summary |
| 3772 | "on Auto, the agent that ran last is the one asked" | A | agents-session-reads: summarize with actual last maker while header stays Auto |
| 3785 | "a subagent's conversation points to the one that started it" | A | agents-subagents: child summary refusal points to parent |

**`box/test/transcript-storage.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 19 | "opening a legacy chat keeps its pictures readable and a turn saves only new or changed messages" | A | agents-claude-turns: legacy picture migration, exact incremental SQLite row writes |
| 79 | "Insights and artifact indexing still see agent usage and shown files after migration" | A | Library and Insights projection regressions, saved_sessions |

**`box/test/transcript-memory.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 9 | "listing conversations does not parse their saved pictures" | A | saved_sessions: 64 conversations x 2MiB picture rows, listing RSS growth 3 MiB |
| 39 | "Insights reads usage in a saved reply even when a tool returned a large document" | A | saved_sessions: 48MiB legacy tool output narrow projection |

**`box/test/agents/claude.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 985 | "one sent off without saying (Claude Code's default is the background) works on after the turn, under your rules" | A | agents-subagents: background child first words, permitted Read, parent Ask/deny, stray request refused after close (Rust); direct reference scenario passes |
| 1007 | "one whose first words come after the turn ended is still its own session's, and still asks" | A | agents-subagents: child first words and native permission after parent end (Rust); original direct reference case passes; binary stand-in discrepancy noted |
| 1016 | "one sent to work in the foreground and moved to the background on the way goes on after the turn" | A | agents-subagents: running foreground child moved to background survives parent |
| 1034 | "one sent off in an earlier turn goes on when you stop a later one it spoke in, and is listed once meanwhile" | A | agents-subagents: earlier Claude child remains working after a later parent Stop (Rust); original direct reference test passes; binary stand-in discrepancy noted |
| 1057 | "a Claude Code that says only in the launch's result that it went to the background: it goes on after the turn" | A | agents-subagents: launch result alone names background child |
| 1073 | "a call from a subagent the box doesn't know, with no turn under way, is refused" | B | Unknown child call outside parent turn; rare |
| 1087 | "a command, a subagent and another task count until each ends; a stop ends them all" | A | agents-subagents: native command, child and monitor counted once and all stop (actual native request assertions) |
| 1189 | "your message shows in its conversation at once, and the agent that started it is asked to pass it on, as it is" | A | agents-subagents: message to Claude child parent relay and synthetic detail |
| 1239 | "written to while the conversation that started it works: it's told to carry on after, and one it didn't pass on says so" | A | agents-subagents: failed native relay notices, successful native relay no false notice |
| 1265 | "its Explore agents take no messages, and say so" | A | agents-subagents: Explore refuses direct message and says why |
| 1586 | "it goes on there on the model it ran on here, and shows that model's name there too" | A | moves: concrete Claude model alias |
| 1604 | "one on a model of its own goes on it; where Claude Code hasn't said what its default is, or the account there doesn't have it, it stays on the default" | A | moves: explicit model and unresolved/default destination fallback on warmed actual catalogs |
| 3027 | "the model changed in Settings: the next message starts it again with that one; one it doesn't run leaves its subagents on the conversation's" | A | agents-custom-subagents: changed configuration restarts |
| 3046 | "a subagent of yours with no model of its own takes the one subagents use as it is now, not the one the engine still has for it a moment" | C | Separate engine-owned role view removed; native current settings are source, agents-custom-subagents reloads it on next prompt |
| 3063 | "the engine starting again meanwhile doesn't start Claude Code again: it keeps the subagents it has" | C | Separate engine settings restart cut |
| 3077 | "a subagent's tools go by what it may do, with the session's rules over them" | A | agents-custom-subagents: actual Claude child tool asks use role policy and parent rules |

**`box/test/agents/codex.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 504 | "a Codex subagent names its resolved model from the spawn activity" | A | agents-subagents: native path title, resolved model and ran-on row |
| 2050 | "they're its roles in the thread, each with its instructions and a model it runs, and the model its other subagents use" | A | agents-custom-subagents: roles and native configuration |
| 2091 | "one of another maker's models stays out: its subagents use the conversation's" | A | agents-custom-subagents: foreign default model omitted while role retained |
| 2161 | "what one asks during the turn that spawned it is still yours to answer after that turn" | A | agents-subagents: child ask after parent turn; keeper preserves asks/Always after replacement |
| 2170 | "Stop in its session stops it, and so does Codex stopping" | A | agents-subagents: Stop on a native Codex child and idle parent reaches its native turn |
| 2178 | "restarted as you said to, a Codex started before the sandbox was on lets an agent it spawned finish first, then stops" | B | Sandbox setting changed while child has work; rare |
| 2192 | "one still at work when Codex stops ends with it" | A | agents-subagents: active child survives until clean Stop and ends interrupted in its own transcript after restart, both binaries |
| 2282 | "while it works: your message shows in its conversation, and it takes it at its next step" | A | agents-subagents: direct Codex child receives a user row and native steer while working |
| 2296 | "once it's done: your message starts it again, in its own conversation" | A | agents-subagents: completed Codex child starts its own native turn; parent unchanged |
| 2307 | "its turn ending just as your message comes: a turn of its own takes it" | B | Native child finishes during a steer refusal (timing boundary); direct TS case; later (rare) |
| 2314 | "after the bridge starts again (Codex too), you still write to one that's done, in the same conversation" | A | agents-subagents: restart preserves its original native thread ID and parent transcript |
| 2330 | "a Codex that doesn't say whether its agents take messages: you're told to write to the conversation that started it" | A | agents-subagents: missing native child-input capability refuses with explanation |
| 2336 | "one that takes messages only from the agent that started it says so, and nothing is sent" | A | agents-subagents: explicit parent-only capability refuses and sends no native input |

**`box/test/agents/cursor.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 208 | "its agent gets them, each on its own model or the one subagents use when it's one of Cursor's, else the conversation's; changed, it starts again with them" | A | agents-custom-subagents: native vs foreign models and settings reload on next turn |
| 432 | "a subagent at work when you stop shows as stopped in its session, not finished" | A | agents-subagents: Stop child, requested-vs-actual model and interrupted tool |

**`box/test/agents/acp.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 553 | "a subagent's session (another session of the agent's), with its task" | A | agents-subagents: ACP native child task |
| 845 | "Antigravity is given them as custom agents in its home's folder for them, on Flash or Pro as their model says; one taken away goes, and nothing else there is touched" | A | agents-custom-subagents: AGY writes only its own profiles |

**`box/test/agents/store-format.test.ts`**

| Line | Source scenario | Class | Proof or reason |
|---:|---|:---:|---|
| 9 | "legacy sessions acquire the additive stamp on write, and future sessions stay intact" | A | saved_sessions::legacy_header_is_stamped_on_write_and_future_header_is_not_replaced_or_deleted; direct reference test passes |
| 33 | "a handover can check a future folder layout without writing to it" | A | stored-formats: startup refuses invalid/future checkpoint before touching home, both binaries; direct reference handover check |



## Native Windows machine proof (8.2)

The Rust-only native runner uses disposable homes, the real native process
owner and labelled stand-in agents. No installed account or real model is
used. The first full Windows run, before the Cursor merge and the follow-up
fixture corrections, passed the following agent areas:

| Area | Native Windows applicable cases |
| --- | --- |
| Holder | 12/12 |
| Claude Code | 20/20 routes, 59/59 turns (one platform-specific skip) |
| Codex | 97/97 |
| Grok | 10/10 |
| Antigravity | 15/15 |
| OpenCode's pinned 2.2.6 ACP executable | 16/16, stand-in model |
| Cursor | 11/11 |
| Shared steering, updates, session reads | 12/12, 12/12, 10/10 |
| Shared subagents, custom definitions, side questions, Undo | 5/5, 4/4, 1/1, 2/2 |

Cursor's own pinned Bun and its Windows holder and turn proof are in 4.5
above and the final 8.2 rerun. OpenCode's model catalog was 0/8 on both native Windows and a fresh
build of local main on macOS; the catalog and provider refresh belong to
4.7's remaining work. The current-beta history generator needs the frozen
Unix TypeScript reference and cannot create a native Windows home (its
directory fsync fails); it remains exercised under WSL.

The public CLI installers were also checked in the PC's disposable account,
with all configuration and installation folders pointed at a scratch home:

| Program | Real installed version and location | Kuvo's discovery and update information |
| --- | --- | --- |
| Claude Code | 2.1.332, npm `%APPDATA%\npm\claude.cmd` | Installed, version and current latest read; `claude update` |
| Codex | 0.172.0, npm `%APPDATA%\npm\codex.cmd` | Installed, version and current latest read; `codex update` |
| Grok | 1.0.92, `%USERPROFILE%\.grok\bin\grok.exe` | Installed, version and current latest read; `grok update` |
| Antigravity | 1.5.18, `%LOCALAPPDATA%\agy\bin\agy.exe` | Installed, version and current latest read; `agy update` |
| OpenCode | 2.2.6, public native npm package's `opencode.exe` | Kuvo uses its own pinned package, not a PATH install or a separate updater |
| Cursor | 2026.11.22-e9042b2, `%LOCALAPPDATA%\cursor-agent\cursor-agent.cmd` | Public CLI version read; Kuvo's installed row uses its own pinned Bun/SDK and has no separate CLI updater |

The four independently updateable programs were current; none required an
update. Installers, their caches and temporary configuration were removed,
and the disposable account's original PATH was restored. The separate
real CLI check did not sign in or execute a turn.
Cursor's installer reported that its private worker needs Git Bash. Its
public Windows command still returned the version successfully; the worker
was not started. Kuvo's separate Cursor runtime and holder passed their
11 deterministic conformance cases on both Windows platforms.

The restart scenario in `engine-typed` previously accepted a scoped draft
but could leave the original message waiting if the resident exited before
the agent wrote its user row. Mac happened to finish this step sooner. The
selected message now keeps the existing handover marker in the durable
line; the next resident selects it again, and the marker is removed only
once the user row is saved. Explicitly held or unselected messages are not
started by this change. The seven typed-message cases and all 54 session
cases pass on Mac, native Windows and WSL, alongside holder (12/12),
delivery (5/5, four applicable on native), Cursor (11/11) and steering
(12/12). The native ask cards (6/6) and worktree cases (9/9) also pass:
ask-card subjects use native path components and stable wire separators,
and the stand-in's private PATH includes the Windows Git directory.

## One idle rule (4.8)

- The conversation's deadline is shared by every agent. Background commands, unfinished
  children and native work defer it, as in the reference's `closeWhenIdle`. Open threads
  and work restored from a holder participate; a recovered active turn has no idle deadline.
- `agents-idle` uses a short conversation deadline with real resident routes and stand-in
  CLIs: Claude process exit and native resume, shell and unfinished child protection,
  Codex and Grok shared-process reuse and last-user release, and OpenCode's shared server
  with its pinned program and stand-in model. The held-Claude update case crosses a quiet
  sibling's idle deadline before switching releases.
- Deliberate difference from TypeScript: shared processes no longer have their own long idle
  timers. A five-second release grace follows the last user; opening a new thread in the
  grace reuses the server. The reference's direct Codex and Grok background-work tests set
  `timing.idleClose` on the bridge object; its frozen binary has no equivalent testing knob.
- The nine idle cases fail on the old Rust lifetime rule and pass on Mac, WSL,
  native Windows and one-core lokum. The native run also proves a hard resident
  kill leaves OpenCode for its successor, which takes up the same PID and releases
  it without a new turn. Normal keeper shutdown leaves neither OpenCode nor its
  console child running (the former native fixture's hard kill left both).
- Five reference idle tests pass directly on the TypeScript agents. Real Haiku
  releases and resumes its own history; live Codex kept-turn and OpenCode Go
  cases pass. Antigravity's live sign-in is expired; no refresh was attempted.
- The two differing-engine update cases (expected 503, received 200) also fail
  before this change. Native OpenCode's title case failed twice and passed
  once before the combined checkpoint; it failed again on the final run.
  Both title and turn model requests were heard, the turn and tokens were
  correct, but GET session still had no title after 30 seconds. The resident
  shutdown and deletion are clean.
- After the child-holder checkpoint, both idle-parent child tests cross a short
  conversation deadline on the successor before the child finishes. A direct
  child input also crosses its parent's deadline before native acknowledgement;
  it failed without the pending-input protection and passes with it. The Mac
  Codex keeper permission-replay case failed once (reply already answered),
  and passed its single isolated rerun.
- The project-page guard's initial sessions/list request times out on WSL
  at 10.318 s with this change and 10.339 s on the unchanged d4989db82
  build, with the same route and error. Native and one-core lokum also
  saw the guard fail; it is not an idle-rule regression. The WSL Codex
  repeated-question case filed one extra answer once and passed the
  isolated ask-suite rerun (29/29).
- The next child-ask/own-turn checkpoint was merged after the platform proofs.
  The shared-code merge passes the Mac guard: idle 9/9, holder 12/12,
  Claude 22/22, Codex 102/102, Antigravity 16/16, native children 17/17,
  custom children 7/7 and engine-sessions 54/54. Workspace check is clean.

### Desktop transcript parity audit (11-27)

The two-turn Claude fixture was rerun on local main `76714c479`. The first
attempt did not reach its first completed turn; the second, with diagnostics,
completed and compared all six request answers and both stopped homes. It found
31 differing request fields, rather than the earlier run's 34. The three earlier
field paths are not recorded in the previous report, so they cannot be identified
from the old count alone. All 31 current differences are deliberate:

| Request | JSON fields under `data` | Count | Reason |
|---|---|---:|---|
| 2 | `0.metadata`, `0.text` | 2 | Phone prompt decoration is retired. |
| 4 | `0.metadata`, `0.text`, `4.metadata`, `4.text` | 4 | Same phone cut. |
| 2 | `1.id`, `2.id`, `3.id` | 3 | IDs derive from the turn and row number so a recovered turn can find the same rows. |
| 4 | `1.id`, `2.id`, `3.id`, `5.id`, `6.id` | 5 | Same stable ID scheme; no client depends on generated ID spelling. |
| 2 | `0.time.origin`, `1.time.origin`, `2.time.origin` | 3 | Not read by the desktop's transcript `Time` type. The owner stamps a missing origin on portable rows before a move; Insights defaults an unstamped local row to the local computer. |
| 4 | `0.time.origin`, `1.time.origin`, `2.time.origin`, `4.time.origin`, `5.time.origin` | 5 | Same origin behavior. |
| 2 | `0.time.order` | 1 | Not read by the desktop; the transcript comes in resident order. |
| 4 | `0.time.order`, `4.time.order` | 2 | Same order behavior. |
| 2 | `2.content.0.time`, `2.time.streamed` | 2 | Desktop text blocks read text only; the step's `Time` reads `created` and `completed`, not `streamed`. Rust retains per-part times for recovered projections. |
| 4 | `2.content.0.time`, `2.time.streamed`, `5.content.0.time`, `5.time.streamed` | 4 | Same text block behavior. |

The desktop readers are `gpui/kuvo_box/src/messages.rs` (`Time`, `Step`,
`Content::deserialize`). Reasoning completion reads `time.completed`, not either
of the two text-part fields here. No transcript consumer reads `time.origin`,
`time.order`, or `time.streamed`; `order` on a Work Queue item is unrelated.
This conclusion covers the six HTTP answers, not byte identity of the homes;
the latter still have the runtime and file-layout differences listed above.

### Conversation mentions (desktop route audit, 11-27)

`GET kuvo/sessions/:id/mentions` now ranks the owning computer's file tree and
named sessions/bots, using the same folder listing and shared group naming
code. It reads the current session inventory, rather than starting the old
engine just to find a conversation. Project roots come from the project record
and the session's filed project; a session in one of the other named folders
works there alone. The five-second, twenty-entry file cache keeps one shared
listing per roots/date request. A caller that stops waiting leaves the listing
running for other callers, and the last caller cancels it. Nothing runs until
someone asks for suggestions.

`mentions.test.mjs` covers the reference's file names and paths, extra project
folder, newest-file order, limit, exact/prefix/word/project name ranks, accents,
space handling, exclusion of the current conversation, malformed kind and
missing conversation. This scenario passed on both residents on macOS; the
preceding Rust resident answered 404. The existing group-creation/mentions
scenario also passed after the shared naming code was extracted. This uses
existing inventory and folder services rather than changing the old engine or
OpenCode agent implementation.

### The desktop subagent panel

`subagents-panel.test.mjs` runs the real resident against the same session feed on
both boxes. It covers an active child from the background watcher, nested
completed children, failed and stopped outcomes, requested and actual model
names, hidden review parts, and the live panel's transition to completed work.
Rust reads the existing session inventory and background file, follows changes
rather than polling, and shares the display model-name formatter. The legacy
review/seat/engine children have no work record in the Rust inventory and are
not counted as finished subagents. No engine changes are needed for this read.
