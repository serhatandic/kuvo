# Message delivery

Work Queue #809 · Approved design · status at `36db4ec2e`, 2026-11-22

Too many things fail in Kuvo Code because a client asks a box something and waits for the answer: "The draft's outcome is unknown", a bot's tool call ending "Kuvo on this computer is starting", and the Mini "may be asleep or offline" while its box is only busy. This page says what goes wrong, and the three rules that fix it.

## Baseline measurements, 22 November 2026

- **A send's own work on the box is small**: claiming its id and recording the answer takes 10 ms (median) to 50 ms (worst of 40), on a loaded Mac, in a test home. The seconds come from what the request waits on. It looks up where the session runs 2 or 3 times (each lookup retried after 10 s, then 20 s), then posts to the engine or bridge, with no time limit. The app drew nothing useful until all of that came back. It also drew a message from three streams that don't agree (the composer's copy, the queue, the conversation), so a message vanished between them.
- **A tool call** starts a new process, which gets 5 s for the link to accept it, with no retry (`ssh-pipe.ts`). While the link starts or restarts, the pipe is chosen before it listens, so every call in that window fails at once.
- **"Asleep or offline"** is decided by silence, not by an answer: the relay drops a box that missed a 30 s ping, and the app ends its session after 5 s plus 15 s without a pong. The pong comes from the link's JavaScript loop, so **a box that's blocked looks the same as one that's gone**.
- **Load versus design.** Under load, the link blocks its own loop with work done inside requests: file locks that wait (`Atomics.wait`, up to 3 s each), fsync chains, SQLite, `spawnSync git`, `ps` on every request on Macs, an attachment sweep on every send, and session lists read again on every tool call. By design, any lost answer becomes a dead end: the app never asked again, and the box answered "unknown" to a send that a restart cut off.

## Three rules

1. **Send once, deliver once.** Every send gets its id when you press Send, and so does every tool call. A client offers the same id again until its box confirms it. The box keeps each id once: asked again, it gives the same answer. One it was partway through when it restarted, it settles: delivered if it arrived, sent now if not. Nothing ever says "unknown".
2. **One open line per client.** A client opens one stream per box. The box pushes each change on it (sessions, queues, conversations, asks, bots, the Work Queue, computers), and the client draws the last state it received. A request only changes something; the result comes back on the line. A computer counts as offline only after its line has been silent for a while (the box sends a heartbeat). A slow answer is never read as offline.
3. **The box answers from what it knows.** Requests are answered from state the box already keeps: where each session runs, the session list, its queue. Slow or blocking work (git, the engine, fsync, sweeps) runs off the request path, and its result arrives on the line. The link's loop never waits on a lock or a child process.

## Who retries (#5196)

The box retries a message; the app never decides when to send one again. A message the user sent
is never lost, never sent twice, and never needs sending again by hand.

- **What can fail, and how.** (1) *The hand-off to this computer's box*: the box is restarting or
  updating, or the way to it is down, so the request gets no answer. (2) *Delivery to the
  conversation*: its agents here are starting, or its computer is away, asleep or on an older
  Kuvo. The relay says "unreachable" (it wasn't handed on), or a try goes and its answer is lost
  (it may be there). (3) *The box restarting mid-try*.
- **Where pending deliveries are kept.** The box saves each draft in its outbox
  (`run/owned-data/outbox/<operation>.json`) before it answers `202`, and moves it to
  `message-receipts/` once it's settled. Its lanes read the outbox when the box starts, so a
  message survives an app or box restart. A first try to another computer is marked `tried`
  before it goes and cleared if the relay says it wasn't handed on, so a try a restart cuts short
  is settled by that computer, which takes each operation once. The app keeps nothing durable for
  a send; its row comes back from the box's queue. (It keeps a removal's receipt, so a removal its
  box never answered can be offered again after the app restarts.)
- **The schedule** is the box's: each conversation's lane tries its oldest draft first. One that
  couldn't go is tried again 5 s later, or at once when the setup's computers change, the relay
  reconnects, or the system wakes. A frozen ownership decision waits for its change. No client
  needs to be connected.
- **What the app reads.** The conversation's delivery queue (`kuvo/sessions/<id>/delivery` and its
  events) lists each draft still at this box with `on: "box"` and the box's `deliveryLine` (on the
  item, and for the queue): `Not sent yet · waiting to reach studio-mini` until a try went with no
  answer, then `Waiting for studio-mini to confirm delivery`. The words stay the same across
  retries while that computer is away (#5323). A first try that's out doesn't count as maybe there
  until it ends without an answer. The queue reads each record together with which first tries
  are out, under the outbox's writer, and is read again as a first try ends. Settled drafts leave
  the list; the receipt (`kuvo/data/messages/<op>` and its events) says committed, or interrupted
  with the box's words.
- **Duplicates.** The draft's id is its idempotency key. The operation is a hash of the setup, the
  conversation and the id, so offering it again gets the same receipt (`202`, or `200` once
  delivered), and a different body under the same id is refused. The owner takes each operation
  once, so a retry after a lost answer settles it rather than sending it again.
- **What the box waits for before it answers.** A change to a waiting message waits for what's out
  to be answered:
  - Edit or Remove of a draft still at this box waits for its try to its conversation, up to 22 s
    (`OWNER_WAIT` plus two retries).
  - Edit or Remove of a message in this box's paused queue waits for its hand-off to the agent, up
    to 20 s (`HANDOFF_WAIT`).
  - Remove of a message still on its way (`?arriving=1`) waits, up to `HANDOFF_WAIT`, for it to
    arrive and takes it out in the same request.

  A message the agents' own line is handing over (`handing`) is still answered busy at once.
- **What the app still does.** It sends each draft once and offers it again, under the same id,
  only when its own box never answered (`Unreachable`, `NotRunning`) or couldn't take it then: a
  `5xx`, `408`, `425` or `429`, or an `ambiguous` answer. A removal or its acknowledgement is
  offered again under its receipt on the same terms, or after a `409` or `502`–`504` (busy, still
  arriving). An Edit answered busy is saved again at each of the box's next heartbeats, up to six, and then shows the box's words. Each is offered again when that box is next
  heard from on its line (its `hello` or heartbeat, `Line::next_heard`), so the box sets the pace,
  at most one heartbeat (5 s) apart. A line something waits on stays open though no view follows
  it. The app has no timer of its own for any of these. Any other answer is final.
- **Mixed versions.** A newer app with a box before `typed.delivery` sends through
  `kuvo/sessions/<id>/send` the same way. It reads a pending receipt when that box is heard from
  (marked COMPAT; the same runs in tests without a live line), and draws nothing extra where an
  item has no `deliveryLine`. An older box's at-once busy and arriving answers are offered again
  at its heartbeat, as above, so they still settle. An older app with a newer box keeps working:
  the routes and fields are unchanged, and its own timed retries reuse the same id or receipt,
  which the box takes once. It only gets some answers later, because the box waits before saying
  busy.

## What the completed design removes

- "The draft's outcome is unknown", and the client-side fence that kept a lost send from being asked again.
- "Kuvo on this computer is starting" for tool calls: the call waits for its id to be taken, through a restart.
- "Asleep or offline" for a busy computer, and the separate rules for pings, `away_after` and checks.
- The 6 to 10 follows each computer's view opens today (one per list), and request/response reads such as the Work Queue's.
- Messages vanishing between the queue and the conversation, and a multi-second "Sending…".

## Removing the computer picker

The picker still ships. Its approved removal depends on these changes:

- **Merged lists.** Sessions, bots and the Work Queue show all your computers, each row carrying its computer. The Work Queue (`kuvo/work-queue?owner=all`, with copies in `run/work-queue/peers/`), bots (`kuvo/bots` `elsewhere`, from `run/peer-agents.json`), computers (`kuvo/computers/events`) and the Library are setup-wide. The original session list (`kuvo/sessions/list`), waiting (`kuvo/waiting`) and message queue routes still read one box. Their setup-wide topics use `kuvo/setup/…/events`.
- **How the lists travel.** Each box mails its session summaries, waiting items and queues to its peers. It keeps the newest copy it received from each peer (`run/peers/<key>/lists-v1.json`). The one line carries the merged lists from the box the app is nearest to, each row with `computer`. A computer that's off shows its last copy, marked with when it was seen. Actions that need it are hidden.
- **Runs on.** The new-session composer gets a "Runs on" choice next to the model. Starting a session or bot goes to that computer's box.
- **Per-session things** (files, terminals, the browser, Changes) follow the session's computer. They use that box's routes, as they do today.
- **Settings** for each computer live under Computers › that computer.

## How it fits #924

[#924](one-client-process.md) gives every computer one resident box process, with SSH piped into it. That's the process the one line comes from. Its pipe should queue a call until the process is ready, instead of failing after 5 s. Rule 3 keeps that one process free to answer.

## Already built

- GPUI shows a send at once, keyed by its ID, and keeps it until the conversation has it.
- GPUI offers a send its box never answered again with the same ID, once that box is heard from
  ("Who retries"). The box settles an interrupted claim against its queue or transcript. The
  agents bridge persists queued messages.
- Machine and compatibility tool calls wait for the resident box. Sends, session
  starts, Work Queue edits and approved commands keep restart receipts. Durable
  delivery for all tool calls is still partial.
- Work Queue imports and numbering, move bundles, attachments, release
  verification and some sandbox work have moved off the resident loop.
  Other blocking work remains.

- The box shares session summaries, waiting and message queues, and its new-session model and
  agent catalog with its peers. The line serves setup-wide lists and a Runs on catalog. Away
  rows keep their last-seen time and hide their actions. Starts are addressed to the chosen box,
  where its identity is checked before it starts the session (branch `kuvo/delivery-4-merged-lists`).
- The nearest box can open a bot's chat or a session on another computer and carry its live turn,
  queue and asks on the same line. The nearest box queues messages in its durable outbox and
  delivers them to the owner.
- The relay saying it can't reach a computer ends a delivery attempt to it at once, rather than
  after its 12 s wait, so a computer back within those seconds gets what waited for it then.
- The outbox has a lane per conversation: each conversation's messages go one at a time, in the
  order they were saved, and a conversation whose computer is asleep, slow or away holds up no
  other conversation's.
- While a message is out to its conversation (here or on its computer), an edit, Steer, Send Now
  or take-back of it waits for that try's answer, then goes to whichever has it. A message tried
  on its computer with no answer may be there: it's kept as tried, and only the next try (which
  that computer takes once, by its operation) settles it. Until then, changing it answers
  `409 {busy}`, worded as waiting for that computer; the app shows the box's words. A failure
  once the request left counts as maybe there: no answer in time, that computer gone (the relay
  says it left), the relay closing. The relay's "unreachable" (it couldn't hand it on: that
  computer isn't connected) leaves it here's, as does one stopped here before it went or that its
  computer refused. The relay's "unreachable" names no packet; owner requests bracket their
  packets with self-echo markers, so only an unreachable within that request's markers can
  mark it unsent. An unrelated failure is still a reach observation, not a receipt.
  Multipart requests to earlier boxes remain unconfirmed if a part failed, since an
  earlier partial try may complete the assembly.
  Opening it for Edit reads its words at once, without waiting. If a change was already waiting
  on a try cut off by a receiving computer waking, it can wait through the next try while that
  computer appears reachable; otherwise it answers busy.
- Each lane waits on its own: for its messages or ownership to change, for a relay reconnect,
  or for its next try (5 s after one that couldn't go). A remembered unreachable computer is
  not a delivery hold: it may already be back without having sent a copy of its lists (the
  regular peer-copy heartbeat is 60 s). Only a frozen ownership decision waits for a change.
  The outbox's own writes don't wake it. A lane whose task ended is started again on the next
  read.
- On system resume, including a background wake, the platform seam tells the relay to discard
  its old connection or backoff and reconnect immediately; every waiting lane tries again,
  and a lost relay connection ends an unanswered request without waiting out its timeout.
  While remote messages wait, relay reconnect delays are at most 2 s (otherwise at most 60 s).
  Opening a connection still depends on the network (each attempt allows up to 15 s).
- The remote outbox holds off idle system sleep for one continuous episode of waiting, up to
  five minutes, releasing the platform's idle-only assertion as soon as no remote message
  waits. Lid close and explicit sleep still work. More messages during the same episode do
  not extend the deadline.
- The queue names a draft that has not reached its computer: `Not sent yet · waiting to reach
  {computer}`. One that may have arrived instead says it is waiting for confirmation.
  The queue's `deliveryLine` summarizes the waiting drafts, and their individual queue items
  carry the same field; an owner's acknowledged queue copy takes precedence.
- The computer a message reaches keeps where it waited in its draft receipt
  (`run/draft-receipts`): the computer it came from, when it was saved there, and when it came.
- The nearest box keeps the newest page it carried of each such conversation
  (`run/peers/<key>/conversations/`, without inline attachments) and answers it, marked `away`,
  while that computer is restarting, updating or off. The desktop reads a remote conversation's
  newest page through its own box, so it shows that last transcript with one quiet line instead
  of an empty page (`line.kept-conversation`, PROTOCOL.md).

### Answers to agent requests

The resident seals an explicit native permission or question reply in its
conversation's `ask-replies/` folder before confirming it. The key includes the
conversation, turn, native request and kind. A read does not consume the record:
the held agent replays only requests it still needs answered. An unrecognised
reply format is left in place and can't be overwritten by another answer.
The keeper changes the executable, not these files.

Codex's asynchronous cards instead submit a user message. The resident admits
that message to the ordinary durable inbox using a stable ID derived from the card.
The inbox and transcript remain readable by earlier residents. A recovered card
checks the line and the native delivery receipt rather than submitting another
message. On a supporting holder, the receipt also names the holder and controller
generation. Native acceptance or refusal is recorded by the holder, which
coalesces repeats of the same answer ID. Absence of a send is proof only after the
old controller has been fenced by a later generation of that same holder.
Earlier holders and residents do not have all these proofs: an uncertain answer
remains saved, rather than being discarded or automatically sent twice.

Still to build or verify end to end: the desktop's switch to merged topics, picker removal
and Settings relocation, the rest of the off-loop work, and full tool-call
delivery and restart coverage.

## Building: the line (branch `kuvo/delivery-3-one-line`)

Rule 2, for one computer at a time. The merged lists come later and ride the same line.

**Added on the box.** One route, `kuvo/line` (feature `line`), answered in whichever process took the request: the resident serve, or the relay host where the launch is still split.

- `GET kuvo/line?line=<id>&after=<n>&watch=<topics>` opens it. `watch` holds the client's topics, `{name: route}`, as base64url JSON. Every topic is a route the box already follows: a list's `…/events` (one JSON line per state), or a conversation's events (`api/event`, `kuvo/agents/api/event`). The box runs each one through its own dispatcher, under the same pairing and authority as the line.
- `POST kuvo/line/watch` with `{line, watch}` changes the topics. It answers at once. What it changes comes back on the line.
- **What comes on the line** is one JSON line each. Every line but the heartbeat has its number `n`, counted per line:
  - `hello`: `{line, fresh, beat}`, sent first.
  - `{t, n, d}`: what topic `t` said: a state, or one event.
  - `{t, n, refused: {status, message}}`: the box turned the topic down. It ends after a 4xx. After a 5xx (the engine isn't ready), the box tries it again by itself.
  - `{t, n, gap: true}`: an event topic's source dropped and came back, so events may be missing. The conversation is read again.
  - `{beat}`: every 5 s, with no number.
- **Replay rule.** The box keeps each line's last 4 MB of numbered lines. Its topics keep running for 2 minutes after the stream drops. A reconnect with the same `line` and `after` gets every line after `after`, then the live ones. If the box doesn't know the line (it restarted, or the 2 minutes passed) or the lines are gone, it answers `fresh: true` with a new id. Each topic then starts over from its current state, and the client takes those as a snapshot.
- On a box that can't keep a stream (a one-shot SSH `box route`), `once=1` answers each topic's current state and ends. That client asks again every 5 s, with one request for all topics.

**Added in the client** (`gpui/kuvo_box/src/line.rs`). One `Line` for each computer's `BoxClient`, started by the first view that follows something.

- It reconnects with its position after any drop.
- 15 s without a line or a heartbeat counts as a drop.
- The line's silence is what makes a computer offline. "Offline" shows only after 30 s of silence, never because one request was slow or failed.
- A drop is never handed to a view. Each view keeps drawing the last state it received, its asks and queue included, through a restart.

**Removed.**

- Every separate follow stream: the session list, the conversation's events, its asks, queue, subagents and side threads, bots, group chats, the computers list, notices, usage, waiting, moves, the Library, Settings pages, Changes, wake-ups, background work, accounts, and the `poll_if_missing` fallback. Each `follow_*` in `kuvo_box` stays as the view's handle and becomes a topic on the line.
- The polling reads the line replaces: the conversation's 5 s fallback read, the lists' 30 s reads, the per-stream backoffs and quiet-retry rules, and `EVENT_QUIET_TIMEOUT`.
- "What it asks you couldn't be read" and "The queue couldn't be read" for a dropped connection.
- A computer's `Away` coming from one failed `kuvo/info`.

**Also built.**

- An event topic whose source says nothing at all for a minute is opened again by the box, with a gap. A stalled engine stream never freezes a conversation.
- Edit changes a waiting message in place (`queue.edit`, #5107), keeping its id and place. The
  edit names the revision it opened, and where the message waits decides it between deliveries,
  so it goes once. A draft whose delivery answer was lost is never handed back from the outbox
  while its conversation's queue has it: that was how an edited message went twice.
- A message sent while the agent works stays in the conversation, with one quiet line, until the
  agent has it (#5060). The queue over the composer holds what waits for the run.
- A queued message still on its way keeps Steer, Send Now, Edit and Remove. `DELETE …/queue/<id>?arriving=1` takes it out as it arrives (`409`, asked again), or says it went to the agent already (`404 delivered`).

**Next, on the same line.**

- A box-side snapshot of the open conversation, so the client stops reading its page after each step.
- The Work Queue's own events, which replace its request/response reads.
- Steer and Send Now settled by the box for a message still on its way.
