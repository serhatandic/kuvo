# Usage readings

How plan usage is read, merged and shown. Kuvo reads on the computer where someone signed in;
neither the desktop app nor another computer receives the credentials. See [agent accounts](agent-accounts.md) for sign-in ownership.

## Per provider

- **Claude:** Claude Code stays the credential owner (a second refresh can sign it out). Use its
  full `get_usage` snapshot; turn events fill gaps but never override a fresh full meter. Read the
  OAuth organization and tier from the signed-in account's profile (on Mac, Claude Code's saved
  OAuth profile) and map legacy and current scoped windows. A profile mismatch refuses the reading.
  Where the profile fields lag an upgrade, the native CLI's plan is the fallback.
- **Codex:** native `account/rateLimits/read` for CLI sign-ins, WHAM for OpenCode OAuth. Never
  refresh a CLI's rotating token independently. Use a window's actual duration, not its
  primary/secondary position (a weekly-only answer is still weekly). A complete native reading
  replaces earlier windows, including ones heard during turns. If it omits the plan, ask
  `account/read` on the same server. A changed sign-in triggers a new reading even for the same
  member. On a changed sign-in, plan or set of windows, Codex refreshes its own model cache
  with `debug models` before a new app-server lists the models. A live
  `account/rateLimits/updated` belongs to that server's turns even without a thread ID.
  Deliver it in order with turn completion, including during recovery. The usage service
  checks the server's sign-in against the current credentials before accepting the reading.
  The account worker can finish updating the catalog later.
- **Grok Build:** Kuvo owns CLI API keys, exchanged for a short-lived access token. Secondary lookups
  fail without undoing a successful usage read. A failed exchange, deadline, connection and
  unexpected response stay distinguishable.
- **SuperGrok (xAI through OpenCode):** read xAI's billing endpoint with OpenCode's
  credentials. Read settings hourly when billing omits the plan. An explicit team-only quota
  removes an older personal ring.
- **Antigravity:** never its sign-in: Kuvo doesn't read it, send it anywhere or renew it, and asks
  no Google host. It's read from agy's own local server, which runs only while agy does, so between its runs there's nothing to ask ("read only while it runs"). A reading it took stays current for
  its ten minutes like any other; a reader with nothing to ask never greys it. Its windows are its
  groups' ("Gemini Models"): which model IDs a group counts comes from agy itself (the group's
  "Models within this group" and each model's label and ID in its status), never a list of ours.
  A conversation that stops at its limit without a time is read at once, while agy still runs,
  and waits until its model's group resets. A ↻ while agy isn't running opens it with a
  conversation and sends nothing (`Agent::open_for_usage`), reads its server as it comes up, then
  closes it and removes that conversation's files: agy's list is as it was, no tokens are spent.
  Only a ↻ does: a passive read never opens it. Until `agy` supplies
  its maker account identity, an opaque `agy` sign-in is never merged across computers. Gemini has
  no standalone meter.
- **OpenCode Go and others:** an idle rolling window has no reset (only zero usage at the
  full-period placeholder). An ended subscription beats an older active reading. Console OAuth
  grants name the member and workspace; opaque API keys only prove equality of the same key, not
  of two keys on one subscription. A saved connection is not proof of a separate subscription.

## One model, from the reader to every client

- **Windows:** one `Window` model: stable semantic identity, actual units when given, source (turn
  or usage). Unknown values are absent, not zero. The last good reading stays distinct from the
  latest attempt; freshness and expiry are reported in one place. A failed read greys the last
  reading, but not a turn's own reading (only a refused sign-in does) and not a reader that has
  nothing to ask on that computer. After a reset, show waiting for
  a reading, not the old percentage.
- **Reset times:** for the same account and limit, a reset up to five minutes earlier or later
  belongs to the same window. Each computer keeps the reset it already showed while accepting
  newer readings and sharing warning history. Compare with that fixed time on every read.
  A small shift alone never proves an early refill.
- **Errors and scheduling:** distinguish expired sign-in, network, invalid response, rate limit
  and refused request, and primary from optional requests. One refresh schedule, bounded calls,
  Retry-After honoured (including forced refresh), provider minimum intervals kept where the maker
  asks.
- **Passive reads never launch a CLI.** A passive limits read (rings, menu, deadline wake,
  restart) may read running providers and HTTP makers, never a coding-agent CLI; only an explicit
  refresh asks the native Codex or Claude CLI, or opens Antigravity's `agy` to read it. One Claude refresh reads each signed-in
  account once, in turn, and a second press joins that round. Claude's idle grant check never
  launches a CLI just for a reset deadline. A limits feed a client opened may request a full
  reading when a known account has no reading, only turn data or stale limits.
- **Other computers’ readings.** Keep the last reading when a computer goes
  away. Before picking a holder for a reading or a reset count, exclude
  computers the relay has reported away. Another connected holder can still
  answer. Reading changes and reset decisions wait for that computer’s return.
- **Last usage before standby.** A query's latest summary and the last complete record
  copy can arrive at different times. Use the summary time only for its own query.
  A draining guest offers its tail once to each connected personal reader that
  advertises `sandbox.work`. After the session flush it recounts local usage and
  serves packed pages from each reader's committed cursor. The whole exchange has
  three seconds, with no retry or extension of the idle clock. A reader that commits
  the final scanned, issue-free page has coverage through standby. A new connection,
  an interrupted observation or a restart drops this in-memory proof. A missing
  handoff leaves a dated note and the ordinary copy can continue next time.
- **No periodic wake.** With no connected client and no deadline, usage has no periodic wake: it
  reads on demand and at known deadlines, never polling every signed-in computer. Insights keeps
  its index current from file-watch events with saved per-file checkpoints, and reads serve the
  index; never add a timed history walk or a separate Insights process.
- **A file is opened once for each change.** What a look at a transcript or log taught is kept for
  every one there is, also when it had nothing to count: in memory until the next look at everything,
  or the next that writes anyway, then on disk, and it goes with its file. Never cap it by a number:
  a look at everything goes in order, so a cap makes each one read again what the last forgot.
- **A conversation's title lives on its newest usage record.** A file notification can mean
  only a header changed. Check the transcript files separately from the parent, bot ownership
  and native threads that affect attribution. A title change alone updates the newest record
  and its checkpoint. Pinning, archiving and reading need no transcript. A model or mode
  notice can advance the transcript revision without changing any usage.
- **Insights sums** use plain IEEE-754 addition in the earlier box's order, not SQLite's
  compensated `SUM`, so both boxes' answers match exactly. Summaries still loading are never
  cached or saved as complete.
- **Several accounts and computers:** readings are shared over the relay. Keep all sign-in
  locations for actions, but use one trail per confirmed account and semantic window; duplicate
  sign-ins never overwrite one another. Merge accepted snapshots by newest still-valid reading: an
  expired or stale snapshot cannot block a valid new one. Keep corroboration for dubious local
  observations and the notice deduplication/pace trail. Never assume a match for unknown identities.
- **Resets left** (`limits_counts.rs`): a count is an observation of its own, with its own time
  (`read`), and the computer that can make it is often not the one that read the limits beside it:
  on a Mac, Claude's sign-in is in the Keychain, so only a Linux or Windows computer counts its
  resets. The row shows the newest count of any computer, never one picked by who read the limits.
  - **Signs:** a window that starts over before its time, a count that went down without an expiry,
    and a use in Kuvo each are a sign that a reset may be used (`resets_used`, by account and by the
    computer that noticed). Computers pass on what they know, with the name of the one that noticed,
    the time that one gave it and how long ago that was, never a converted time: those would echo
    between clocks that differ. A count names the signs its computer knew when it asked (`knew`),
    and is offered only when it knew all of them. Otherwise it's `old` on the row's extra, `usable`
    is false and the card has no reset row. Only a certain sign (`sure`: the count went down, or
    Kuvo used one) also lets a window that started over early be believed without a second reading.
  - **Reading it again:** the computer that can does so at once when a sign says so, when the first
    reset expired, and on a press. Other computers ask the one whose count is the newest, with how
    old the count may be (`countWithin`, a length, not a time). Otherwise it's asked at most hourly,
    only while someone looks, by one computer for all, and isn't offered once it's two hours old. A
    failed ask waits five minutes, or as long as the maker says, and then another computer that can
    is asked. Asked for a count it already has, a computer sends its readings again: the last mail
    may have been lost. Fresh limits of another computer never put off a count that's due.
  - **Per provider:** Claude answers resets apart from the limits (`Agent::read_plan_resets`), Codex
    and ChatGPT give both in one answer. A provider that gets resets gives its count's `read` (when
    it was asked, not answered) and goes in `counts_resets`; the rest follows.
  - **Spending a Codex reset:** Codex uses `request` as the `idempotencyKey` for
    `account/rateLimitResetCredit/consume`. Retry with the same request ID and credit ID,
    even if the first answer was lost.
- **Views:** account rows, card words, Ledger meters and menu rings are all assembled in the
  resident from the same accepted reading, freshness and error state; the app draws, it never
  reads or merges usage. Old fields stay for mixed versions.

## Fields clients use

`data.rows`, `rail`, `card`, `rings` and `usage.meters` stay. Each Ledger meter has `state` (fresh,
stale, expired) and, for a plan window, `window` (its ID). The sidebar's and the at-work menu's rings carry
optional `state`, `readAt` and `freshUntil`; `freshForMs` is a compatibility countdown, not
another calculation. Use them with the supplied card words; never recompute usage from individual
`accounts`. For a sign-in action use `row.usage.problemOn` (computer key, name, provider, here) to
open that computer's Accounts, falling back to the existing action on older computers.
`problem.kind` stays; `problem.reason` adds the specific failure. One account may have several
sign-ins on a computer: keep them for actions, show distinct computer names.

Tests use only stand-in maker replies and scratch homes, never a real credential. A refused
identity, a missing response field, a stale or reset window, and a duplicate sign-in on two or
three computers are separate scenarios.

## What other computers used

Plan limits go to the other computers as they change. Following the rings alone
doesn't request Insights. A read of one of the Insights views, account hours or
`plan_limits` with usage can ask the other computers for new usage records.
A manual refresh can ask immediately. An ordinary read can ask again after
15 seconds, or after two seconds if the previous page says there's more.
The app reads every two seconds while waiting and every twenty seconds once
caught up. Closing the view stops those reads.

The desktop asks for a summary of today or the last 7, 30 or 90 days.
For a long history the owner runs the same grouping queries as the reader,
restricted to its own records and rollups, the selected days and filters.
The preceding period contributes only the sums for the comparison. A change
of period or filter can ask at once. Unchanged groups cost a digest check.
For a change, the reader can request a delta from those exact groups. Each
side keeps at most 2 MiB of original bytes per cached answer for that purpose.
The origin keeps one answer per reader. When the query or digest differs,
or the packed groups cost less, it sends those groups whole.
The reader excludes that computer's records while using its groups, then
ranks the combined rows. Partial figures carry a note. An older computer
continues with record pages and the page stays updating until they arrive.

A summary never advances the record cursor. A complete record copy takes
over once it covers those groups. A summary that includes older rollups
can cover more than the available pages. The groups are held only in memory
and leave with the computer. For a retired computer, only the usage copied
beforehand can be counted by a survivor.

To keep a copy if a computer is lost or a rental ends, a reader checks once
its last complete copy is a day old. On first contact the first check is due
in a day. It waits for the other computer to be in reach and sends the ordinary
cursor without asking for account hours or a recount. An unchanged index answers
with freshness alone. If there is more, each committed page schedules the next
one a minute later, at most 100 records per minute per computer. A restart keeps
the deadline. A lost answer waits until the next day or the next screen read.

Each computer keeps the cursor it has committed. The sender looks one row
past the hundredth record to tell whether another page is needed. The next
read continues at the saved cursor, even after a restart. If the last page
was full, the reader still stops there. A later check with no new records
can confirm freshness without sending the records again. The 45-second
freshness window controls how the saved numbers are described. A computer
that goes away before the next page can leave its latest activity uncopied.

What's here is shown at once. `updatingComputers` are the ones being asked, for 30 seconds at most;
`behindComputers` are those whose latest isn't here (offline, silent or on an older version), each
with `at`, when all of its usage last came, and `computerNotes` says it in words. Never show a
number of theirs as current without those two.
