# Kuvo Link

How boxes and clients talk. Every computer runs a box (`box/crates`). Kuvo's desktop app
(`gpui/kuvo_box`) reaches its own computer's box over loopback HTTP, and your other computers' boxes
through the paired relay. A computer is added with a code and an approval, never over SSH. Boxes talk to each
other as peers, by end-to-end encrypted mail through the relay. Read [How Kuvo works](../docs/architecture/how-kuvo-works.md) first.

This protocol is internal and changes without notice. The README names [what's meant for others to use](../README.md#build-on-kuvo).

Run `scripts/route-shapes.sh` from the root for `protocol/ROUTES.md` (kept out of Git).
It combines the [baseline schema](../box/crates/kuvo_protocol/schema/README.md) with the Rust
additions. Check the feature on the serving box before calling a route. This file holds only what a route can't say:
the principles, the wire below the routes, and the few rules per area that a client must know.
Add a rule here only when the route can't say it, and keep it to a few lines. Shared test vectors
are in `vectors/`.

**Principles.**
- **A box decides, a client draws.** A box answers facts in its own words: labels, confirmations,
  why something can't be done, and the actions a row offers. A client shows them. It works nothing
  out that another client would need too. For worded sizes and relative timestamps, the raw field
  stays beside its optional Words (and Short for compact times) field. These are display words
  made at the reading box, never sorted or saved in place of the original. A missing raw fact or
  a box from before these fields may have no words.
- **Equal computers.** Each box works with no client and no hub. Lists merge across computers.
  Each row names its computer (`computer: {id, name}`), and a client sends a row's actions to that
  computer's own box.
- **Ids, and delivery once.** A client gives what it sends (a message, a draft, a save) an id of
  its own. It sends it again under the same id only while its box hasn't answered, once that box is
  heard from again, never on a timer of its own. A box takes an id once, and retries delivery itself.
- **Features, not versions.** A client checks `kuvo/info`'s `features` before it uses a route
  ("Features and mixed versions").

The retired Swift Mac app and iPhone app left wire names behind (`phone`, `phones`, `host`, `mac`)
and the relay's push kinds. Nothing new uses them.

## Keys and addresses

Each device (a computer's box, a desktop app) has:
- a **static key** (X25519), which identifies it to those it's paired with;
- a **relay secret** (32 random bytes), shown only to the relay.

Its **address** is the first 16 bytes of `SHA-256("kuvo-link address v1" || secret)`. The relay
checks a connection's secret against the address it claims, so only the device itself receives
what's sent to its address. In text (links, JSON), keys, secrets, addresses and tokens are
base64url without padding.

## The relay

One WebSocket per device, binary messages, the first byte the kind (`relay/`).

| Kind | From | Bytes | Meaning |
| --- | --- | --- | --- |
| `0x01` hello | device | `secret(32)` | Comes first. A second connection with the same address replaces the first (closed 4002). |
| `0x01` welcome | relay | `address(16)` | The secret was fine; this is your address. |
| `0x02` send | device | `to(16) payload` | Pass `payload` to `to`. |
| `0x02` deliver | relay | `from(16) payload` | Something sent to you. |
| `0x03` unreachable | relay | `to(16)` | Nothing is connected at `to`; what you sent is dropped. |
| `0x04`–`0x06` | | | Retired: the phone app's push registration and pushes. The relay drops a `0x04` or `0x05` unread and never sends `0x06`. |
| `0x07` gone | relay | `address(16) reason(1)` | A device you sent to on this connection has a new connection (0) or none (1, or any other value). Your sessions with it are over. |
| `0x08` renew | device | `pass(16) at(8)` | Renews the setup's lease on this connection ("Your setup"). `at`: the device's wall time in milliseconds. |
| `0x08` lease | relay | `at(8) expires(8) remaining(4)`, or `at(8)` | The lease as renewed: when it ends by the relay's clock and in how many milliseconds. With `at` alone it isn't renewed. |

- Known kinds keep their lengths. Once welcomed, a device skips a kind it doesn't know, so a new
  kind goes only after the welcome.
- The relay handles one connection's sends in order. What comes back for them (`unreachable`, and
  the `deliver` of a send to the connection's own address) comes back in that same order. A box
  relies on this to tell a start the relay dropped from one that got there.
- An empty `send` between two self-addressed echoes checks an address whose current
  presence is unknown. It carries no link frame. An `unreachable` between the echoes
  defers a waiting draft. The echoes must come back on the original connection.
  A departure already observed on that connection needs no check.
- `gone` is sent once and never queued. It goes, before anything the new connection sends, to every
  device that this connection sent to or received from (up to 1,024 and 256). Each of them ends its
  sessions with that address. A handshake already on its way starts over under a new session number.
- A box never forgets a session while its relay connection stays up. It ends one only by telling
  the other side (a close), or because of what the other side did: a close, a new handshake,
  `unreachable` or `gone`. A frame on a session the box doesn't have gets a close.
- `payload` is at most 65,600 bytes. The relay closes a connection for anything bigger (4000), a
  wrong secret (4001), far too much too fast (4003), or too many from one IP address (4005), and
  holds back one a little too fast. A device counts as there while it answers pings or sends
  anything, so a client keeps its pong from waiting behind a big body.

## Link frames

Inside the relay's `payload`: `kind(1) session(4) body`. `session` is a random number the client
picks for each session, so frames from an older session are never taken for a newer one's.

| Kind | Body |
| --- | --- |
| `0x01` | Handshake message 1, client to box |
| `0x02` | Handshake message 2, box to client |
| `0x03` | One encrypted transport message ("Requests on a session") |
| `0x04` | Close (no body): either side stops the session |
| `0x05` | Mail: one message sealed for a device that may not be connected (`session` 0; "Mail between computers") |

## Sessions

**Noise_IK_25519_AESGCM_SHA256**, prologue `kuvo-link v1`. The client starts with the box's static
key, and the box checks the client's key in the first message. The payloads are JSON:

- first message: `{v: 1, name, app, client: "desktop", pair?}`. `pair` is there only while
  pairing ("Pairing"). If `client` isn't `desktop`, the client is an installed phone.
- answer: `{v: 1, kind: "mac" | "machine", name, app, engine}`. The box answers only a key it has
  paired, or the token it's showing; anything else gets a close. Each side closes on a `v` it
  doesn't know.

After that, transport messages go both ways, in order. One that doesn't decrypt ends the session.
On a legacy setup, a pairing that waits for a standby-backed save answers `waiting` and `save`, and
opens no session. The client then retries with `save` in its first message.

**Reach.** A computer is away only once its line has been silent for 30 s; after 15 s, a client
reopens the line. A slow or failed request never makes a computer away, a dropped stream is never
shown (each view keeps its last state), and a read that failed because the link went is read again.

## Requests on a session

- Each transport message decrypts to `headLength(2) head(JSON) body`, at most 65,519 bytes. A
  longer body goes in pieces.
- Heads: `{t: "req", id, m, p, h, end}` (`id` counts up from 1 per session; `end: false`: `data`
  pieces follow), `{t: "res", id, s, h, end}` with the body's first piece, `{t: "data", id, end}`,
  `{t: "cancel", id}` from either side, and `{t: "ping"}`/`{t: "pong"}`. Event streams go on until
  they're cancelled.
- A request's body is at most 16 MB, all its pieces together. A client refuses a larger one before
  it sends any of it. A box answers every request it doesn't take: `413` for one over that, `400`
  for one it can't read. (Boxes up to beta.104 drop both without an answer.)
- A client pings while a request waits with nothing back. With no answer, it ends the session
  after 15 s, plus 1 s for each 64 KB it sent that hasn't been answered yet. A ping is answered at
  once.
- `h` carries `x-opencode-directory`, `content-type`, `idempotency-key` and `upgrade`. The box adds
  OpenCode's password itself.
- **Paths.** A route is picked by its path before `?`; methods can be any case. Each path part and
  query value is percent-decoded once and encoded again (RFC 3986), and empty parts are dropped.
  The box answers `403` for a fragment, a space at either end, a bad escape, a backslash or control
  character, `%2F` inside a part, a `.` or `..` part, or `..` in a query value.
  Only a query value that the route declares as a folder or a file (`paths` in the schema) may hold
  a backslash. (A box up to 0.8.0-beta.105 refuses a Windows folder with `403` on some routes, and
  answers `403` instead of `404` for a route it doesn't have when a value holds a folder.)
- **Shapes.** Every answer from a box's own routes matches its shape in the Rust protocol schema: only the named
  fields, and a nullable field sent as `null`, never left out. A refusal is JSON (`{message}`, or
  `{}`), never an empty body. Where the box knows when it can go on, it says so in `until`
  (milliseconds since 1970); its `message` says the same for a client that doesn't read it. A `kuvo/…` route the box doesn't have answers `404 {}`.
- `api/…` goes to OpenCode's API, and `kuvo/agents/…` to the coding agents, on the same paths
  (`503` while `kuvo/info`'s `agents` is false). Sessions on the coding agents carry
  `metadata.kuvoAgent`. A new session on one of their providers is made there, never on OpenCode.
- **Sockets.** A request with `h.upgrade = "websocket"`, to a route that's a socket, has an
  empty body. The box answers `res` with `s: 101` once the socket is open, or with another status
  and `end: true`. After that, each `data` frame for that `id` is one socket message, either way: text, or binary
  with `h.type = "binary"`. A text message too long for one frame comes in pieces; a binary one
  isn't sent (the live view makes its pictures fit). The client closes with `cancel`, the box with `data` `end: true`. On
  the box's own HTTP server, the same upgrade takes Basic auth.

## Sending without waiting

The full rules are in [Message delivery](../docs/architecture/message-delivery.md). What a client relies on:

- A send gets its id when you press Send. The client draws it at once, keyed by that id, and keeps
  it until the conversation has it. It sends it once. Only a request its box never answered (the box
  restarting, the way to it down) or couldn't take just then (`5xx`) is offered again, under that
  id, when the box is next heard from on the line (`hello` or a heartbeat). Whatever the box answers is final: from its answer on, the box
  retries delivery (docs/architecture/message-delivery.md, "Who retries").
- A change to a waiting message (Edit, Remove, `?arriving=1`) is answered once a try or a hand-off
  to the agent that's out has been answered, or the message has arrived, within a bounded wait.
  A client offers a busy answer again only when the box is next heard from, never on a timer.
- A box takes an id once (`box/crates/kuvo_engine/src/typed.rs`: `idempotency-key` on `…/prompt`,
  `kuvo/sessions/<id>/send`, `…/queue/add`). A repeat waits for a send still on its way, gets the
  same answer for an hour after one that went, and is tried again after one refused or never
  delivered. A message taken out of the queue is forgotten, so Undo can add it back under its id.
- A request that arrived whole goes on even when its sender's session ends.
- After a restart, the box checks a pending send against the queue and transcript. It counts it
  delivered if it got there, and sends it now if it didn't.
- Routes that make something take an operation id (`request` on `POST kuvo/bots`,
  `x-kuvo-operation` on `POST kuvo/work-queue/items`). The same id gets the same answer.

## The line

Feature `line`. A client opens one stream to each box, and everything it follows there comes on it.

- `GET kuvo/line?watch=<topics>[&line=<id>&after=<n>][&once=1]`. `watch` is base64url JSON
  `{name: route}`. Each route is one the box already follows: a list's `…/events` (one JSON state a
  line) or a conversation's events. The box runs each topic through its own routes as the line's
  asker, so a topic is allowed exactly what its route is. `POST kuvo/line/watch` changes the
  topics. A `404 {fresh: true}` means the box no longer knows the line: open it again with every
  topic.
- On the line, one JSON object a line:
  - `{hello: {line, fresh, beat}}` first;
  - `{t, n, d}`: what topic `t` said (a state, or one event);
  - `{t, n, refused}`: after a 4xx the topic ends; after a 5xx the box retries it;
  - `{t, n, gap: true}`: an event source dropped or went quiet. Read what it's about again;
  - `{beat}`, every `beat` ms while the line is quiet.
- **Resuming.** Reopen with the same `line`, and the last `n` as `after`. If the box still keeps
  the lines (4 MB, for 2 minutes after the drop), it replays every one after `after`, with
  `fresh: false`. Otherwise it answers `fresh: true` with a new id, and each topic starts over from
  its state now. Read again whatever the event topics are about.
- **Once.** Where no stream can be kept (a one-shot `box route` over SSH), ask with `once=1`. The
  box sends the hello and each topic's state, then ends. Ask again every few seconds.
- **Older box.** A `404` for `kuvo/line` means a box from before the line, which is updating. Retry
  as after a drop, keep what each topic last said, and never show the `404`.

For `kuvo/work/background/<session>/events`, `kuvo/work/subagents/<session>/events` and
`kuvo/wakes/<session>/events`, a topic can ask for `?changes=fields`. Its first `d` is
`{revision, page}`. The page has times in place of changing age words. Session and command
times are Unix milliseconds, wake and watch times Unix seconds. The reader uses the same
display words as the box. The box still decides which jobs have ended and when a row expires.

Later `d` values are `{since, revision, changes}`. Apply changes to the raw page at `since`.
A `set` replaces one value. A `fields` object maps keys to changes, with null removing a key.
A `rows` array holds ordered edits, each with one key. `remove` takes an index, `insert` and
`edit` take an index paired with a row or change, and `move` takes the old and new indices.
Indices start at zero and refer to the result of all preceding edits. A returning view
can append `&since=<revision>`. The same caller may resume the same route while the box
retains that revision. Otherwise it gets the current page. A reader missing a base or
edit requests just that topic anew without `since`. A reader omitting `changes` gets the
usual fully worded states. An older box ignores the query and sends those same states.

Setup-wide topics publish the kept peer copies in their first state. `pendingComputers`
names reachable setup members whose first copy is still coming. An empty copy is complete.
Away peers keep their last-seen rows and cannot act on this line.

Notice IDs remain stable with their owner. Read the setup's `dock` count directly to avoid
counting an ask twice across Sessions and Bots. Activity counts only current work and exposes
last-seen sessions separately. Activity Output bytes and archived-session actions go to each row's
owner. The archive owner rechecks its own confirmation revision before a write.

A conversation's owner supplies its directory and tool readiness. Search asks reachable peers
at query time and reports `awayComputers` separately from `unavailableComputers`. The matching
snippets travel in memory. An owner still building its index answers with what it has and says
`incomplete`. A client asks the `incompleteComputers` again in a moment. With `brief=1`, only
the ID, title and update time travel with each result's snippet. Earlier peers can return the
whole header, which the asking computer shortens.

When both peers offer `search.sandbox-copy`, a rental leaves settled search text and brief
headers (including parent IDs) on the main computer. If a rental leads, the personal computer
with the lowest key holds them. Memory mail `POST search/copy` carries base64url zstd JSON.
`Check` compares the SHA-256 digest of the ID to update-time map sorted by ID. If different,
compare digests by first byte of the ID's SHA-256 and ask for revisions only in differing groups.
`Change` carries deletions and new or changed rows (text or a `line.copy-deltas` edit).
Each batch checks the previous and resulting revision and commits with a receipt. If one row
fails validation or a SQLite constraint, the holder discards its words and commits the rest.
The digest includes the refused ID and revision. The receipt names newly refused IDs in
`refused`, and `Check` reports all outstanding refusals. A reconnect skips those revisions
along with committed rows. A changed revision replaces a refusal with a whole row, and a
deletion clears it. The copy remains incomplete while any refusal stands.

If a batch fails as a whole, the rental waits 15 seconds before checking again. Each failure
doubles the wait up to one hour. Index updates wait for the same deadline. Success, a change
of holder or the holder coming back resets the wait.
The holder announces `searchCopies` by rental key once complete.
A former holder deletes its file when it learns the new holder has finished.

If a rental cannot answer, Search asks that holder alone (`GET search/saved`, `owner` is the
rental key). Results have brief headers and name the rental. Search never requests a wake.
Optional `searchNotes` explain a missing or incomplete copy without requesting a retry.
A computer without this capability keeps the earlier live search.

`GET kuvo/setup/find?q=` (feature `search.names`) finds Work Queue items by number, title and what
they say. It reads only this computer's copy, so nothing goes between computers. At most 50 are
answered, with how many there are (`itemsFound`). `#` in front finds only numbers. Without `q` it
answers the items waiting for you and, in `places`, those `ids` name: one left out is gone.

## Setup-wide lists

Features `line.setup-lists`, `line.merged-sessions` and `line.merged-waiting`. The nearest box
merges what every computer in the setup last told it. A client follows the merged topics on that
one box's line (`kuvo/setup/…/events`). Each topic sends a whole snapshot. With
`line.merged-sessions.changes`, a client may follow `kuvo/setup/sessions/list/events?changes=rows`:
a line with `full: true` is the whole list, which replaces the one kept (the first line always is);
any other line has only the sessions changed since the line before, and `gone` names those that
left. Every other field is whole on every line.

Between boxes, `line.setup-list-deltas` negotiates revisioned list mail. A full `setupLists`
establishes an `at` revision; `setupListsAck: at` acknowledges the kept copy. A
`setupListsDelta` names `base` and `at`, changed session rows in `sessions`, deleted
IDs in `gone`, and replacement sections (projects, waiting, queues, catalog, bots) only
where changed. The receiver applies it only to the exact base, acknowledges the result,
or asks for repair with `setupListsAck: 0`. With `line.setup-lists-revision`, an
activity heartbeat confirms the base with `setupListsAt`. Only an exact match renews it.
With `line.setup-list-chain` and the inventory check below, a small edit may say
`chain: true`. The next edit names its result as the base without waiting for a
positive receipt. A gap at that edit, reconnect or heartbeat gets the same zero
reply. Full copies, repairs and earlier readers keep positive receipts. Earlier delta readers
still get an empty delta each minute, and whole-list readers still get full copies.
With `line.setup-list-rows`, bots and projects that changed go one by one: `botRows` and
`projectRows`, with `botsGone` and `projectsGone` for the others. Projects are then in the order of
their folders. With `line.setup-list-fields`, a session that changed goes in `sessionFields`: by its
ID, each field that changed as it is now, or `null` where it's gone. A new one stays in `sessions`.

A box that just started doesn't know what the others kept. With `line.setup-lists-check` it asks
instead of sending everything: `setupListsCheck` has a digest of each section in `parts`, and in
`rows` one for each group of sessions (a session's group is the first four bytes of its ID's
SHA-256, big-endian, modulo the number of groups). The answer `setupListsHas` names the revision
kept (`base`), the `parts` and `groups` that differ, and each session kept in those groups with its
digest. Accounts, sign-in and what was asked may not be read yet as a box starts: they aren't gone
for that, and `unread` has the digests kept of them, so they go only where they turn out to differ.
Nothing different: `base` is the acknowledged revision. Otherwise a `setupListsDelta` on `base`
follows. A box that kept nothing, or too much of whose copy differs, answers `setupListsAck: 0` and
gets a full copy, as does one that doesn't answer within a minute.

What doesn't fit one mail goes in parts of 40,000 characters, and counts only once all of them are
there. A box with `line.long-lists` takes up to 1,500 parts, about 45 MB. Any other takes 200, about
6 MB: its `setupLists` has only the conversations used last, as many as fit.

`agents` is what a box announces of itself. With `line.agents-delta`, a change to it goes as
`agentsDelta`: `base`, `at`, and `delta` in the form of `line.copy-deltas`, over the announcement's
compact JSON without its `at`. A small `setupListsDelta` or `agentsDelta` may share a mail with
`activity`, and what changes within a quarter of a second goes as one change. The minute's
heartbeat has its revision in `agentsAt`. A box without that revision asks for it whole with
`ask: "agentsFull"`, naming the one it has in `agentsHas`.
Others get the whole announcement at each change, and every ten minutes.

A `moving` snapshot has up to twenty `moves` between other computers. Each participant
follows its own journal. With `line.move-deltas` and activity revisions, a change may
instead carry `moving.delta` in the form of `line.copy-deltas` over the compact JSON
array of moves. The heartbeat checks it by `movingAt`, its base64url SHA-256 digest
or the empty string for no moves. A missed edit or check asks for `moving` in
`ask: "copies"`. Without a match, a nonempty copy expires after three minutes.
Earlier observers still receive an active snapshot each minute.

With `line.activity-revisions`, the minute heartbeat can also confirm unchanged activity
(`activity.same`), archives (`archiveAt`), notices (`noticeAt`) and merged bell decisions
(`noticeMarksAt`). A receiver missing a revision asks for copies. The same heartbeat can
check a signed document inventory (`docs.same`) and the main computer’s Work Queue
(`workQueue.check`). Older readers keep their separate exchanges.
With `line.still`, a heartbeat marked `still: true` is one to remember, by its `at`. While the next
ones say the same, they have only `at` and that time in `still`. A box that doesn't have it asks for
copies with `missing: []`, and is told all of it.
Client topics are unchanged.

With `models.told`, a computer's models travel apart from its lists, whose `catalog` stays empty.
`modelsAre` is a short fingerprint of them. It goes along with the activity mail on a new
connection. After that it's repeated only on an activity mail that goes anyway, every ten minutes at
most: unchanged models never make a mail of their own. A receiver that keeps another list, or none, asks with
`ask: "copies"` and `missing: ["models"]`, and gets `models`: `{fingerprint, catalog}`. A list that
changed goes by itself. The same list never goes twice to a computer that has it. A computer tells its
models as far as it knows them: no agent is started to list them. One that never listed its own is in
the catalog's `listing`, and is told once something there asks it, such as a picker opened for that computer.
Within a provider the catalog keeps the sending picker's order. Models marked `hidden` or
`retiring` can still name an existing conversation. They never enter `toSignIn` or `startsOn`.
Free models also stay out of sign-in choices. These optional marks are sent only when true.
Through beta 106, senders sorted the models as text and omitted the marks.

With `line.asked`, `setupLists` also carries `asked`: `{asked: [{action, resource, project?, days}],
unread?}`, what that computer's agents asked the person most in the last eight days, by day
(`YYYY-MM-DD`, there), at most 40. A `resource` is what a rule would name (`npm test *`, a website, a
folder, a file), never a whole command or address. `unread`: its counts can't be read. Settings ›
Permissions adds every computer's week together (its rows `asked-*`, with `stop` or, for an hour where
it was pressed, `undo`).

With `line.accounts`, `setupLists` also carries `accounts`: that computer's coding agents' accounts
and OpenCode's providers as its own Accounts lists them (names, states and what's offered; never a
key, a token or a path), and why some couldn't be read. What's done to an account from another
computer (`signOut`, `disconnect`, `remove`, `rename`, or `install` and `update` for its agent) goes
over the immediate lane to the computer that has it, which does only what its own Accounts offers now.
It's never kept for later: a computer that doesn't answer keeps the account as it is. The same lane
asks a computer to look for updates now (`updates`, `look`): it checks its own release feed and its
agents' versions, and tries a failed update again.

- Every row has `computer: {id, name}`; key rows by computer and row id. The answering box's rows
  have `here: true`. Another computer's have `away`, and while it's away `lastSeen` (ms). One rule
  says it, the box's (`standingOf`): a computer quiet under a minute isn't away, nor one that said
  less than ten minutes ago it was switching releases, which has `away: false` and `updating: true`
  instead (show its rows as they are, saying "Updating…"). Runs on still offers neither.
- Rows carry `actions` (`open`, `manage`, `review`, `pause`, `resume`, `messages`); away rows have
  none. A client sends each action to the row's own box, which checks it.
- A remote project's key is `<computer-id>:<directory>`. `kuvo/sessions/page` pages it from the
  answering box's last copy, even while that computer is away.
- **Runs on.** `kuvo/setup/runs-on/events` lists where a conversation can start. This computer
  comes first (`here`), with `pending` until its own catalog is read. To start one, send
  `POST kuvo/sessions` to the chosen box with its id as `computer`. A wrong box answers `409`
  before it makes anything. `offered` has each computer's models with their names and levels, an
  agent's once for all its accounts. One without the feature `models.told` may send a list from
  long ago, so its models aren't said to be known (`known` false on both sides).
- `kuvo/setup/waiting/counts` gives setup totals. `kuvo/waiting/events` stays per computer.
- **Another computer's conversation.** `GET kuvo/sessions/<session>/location`, asked of the
  nearest box, says where a conversation lives from that box's kept lists. Before answering `404`,
  it checks the ID against saved conversations, including older OpenCode history. It answers
  `503` while its own list is pending or the conversation can't be read. To read the
  conversation through the nearest box, use `kuvo/peer-session/<computer>/<session>/<resource>`, as
  a GET or a line topic. Actions go to the owner's own routes.
  Read the owner's `place`, rather than assuming it from its agent: on the Rust box even OpenCode
  conversations are at `agents`; `engine` belongs to earlier boxes.
- **Opening in one answer** (`sessions.open`). `GET kuvo/sessions/<session>/open?limit=<n>`, asked
  of the nearest box, says where the conversation is, whether it runs, its newest page and the
  parts of your messages on it at once. Another computer's costs one trip there (its `location`
  and `messages` are asked together), not three in a row. While that computer is away it's the
  last copy with `away`, and no `place`. Its events are still watched, then read again, as a page
  read before the watch can miss what came between. A box without the feature: ask `location`,
  then the page, as before.
- **Reading its page again** sends only what changed. Ask with `since=<page>`, the `page` its last
  answer named (`since=` the first time). An answer with `since` leaves out what that page had: in
  `data`, `[from, to]` stands for those rows of it, the last included, and `{of: n, row}` for its
  row `n` changed, whose `content` may hold `[from, to]` for that row's blocks; `parts` are only
  those of the messages it gives whole. One without `since` or `heard` is whole, and one without `page` is
  from an earlier release. `page` is a digest of the rows: a reader checks what it put together
  against it, and asks once more with `since=` where they differ. Boxes ask each other the same
  way (`sessionFollow`'s `open.since`), and `open.flowing` asks for events on one zlib stream, each
  part `flowing`. (`kuvo_wire::page` does both ends.)
- **At the end of a turn** the reader may add `heard` to that request (`open.heard` between
  boxes). It names up to 360 strings and complete tool blocks the reader has from the events.
  Use unpadded base64url of their concatenated eight-byte names in slot order. Each name is
  the first eight bytes of SHA-256 of the UTF-8 string, or of byte `ff` and the tool's compact
  JSON in page field order. A writer can leave any value whole. A reply with `heard: true`
  may have `{"$heard": n}` in assistant content for slot `n` (zero based). On the app route
  a string in `data` then carries the rows as raw DEFLATE in unpadded base64url. Unpack at most
  64 MiB. Restore each reference once, apply the ordinary `since` changes and check the complete
  page against `page`. On failure, request just that page again with `since=` and no `heard`.
  The nearest box does this independently on each connection and keeps only verified rows.
  Older readers omit the parameter. Older owners ignore it.
- **Its last copy** (`line.kept-conversation`). The nearest box keeps the newest `messages` page it
  carried of each such conversation (64 for each computer, 2 MiB each, inline attachments cut).
  While that computer isn't answering, the same read answers `200` at once with that copy and
  `away: {computer, lastSeen?, updating?, backAt?}`. Show it, readable, with one quiet line, keep
  the composer, and read again until the page comes without `away`. `backAt` (ms), while it's
  updating, is when it should be back, as long as its last switch took as this box heard it.
  Its `events` topic is refused with a 5xx while that computer isn't answering: read the page
  again then (it comes with `away`), and again until it comes without; the topic's `gap` once
  it's back says to read it at once.
- **Composer delivery** (`typed.delivery`). A client posts a draft, with its own id, to its nearest
  box (`…/delivery?computer=<id>`), which records it before it answers `202` and delivers each
  conversation's oldest draft first, with no client connected, retrying while the owner can't
  answer. The owner takes each id once; only its receipt moves delivery to the next draft, and a
  known move stops delivery rather than reach a second owner. A draft still at the nearest box can
  be removed (with a `receipt`, then `…/ack`), steered or sent now there. A remote draft still
  in the nearest box's outbox has `on: "box"` and a box-worded `deliveryLine` on its queue item:
  not sent yet until a try went with no answer, waiting for confirmation once it may have
  reached it. It stays the same across retries while that computer is away. The queue's existing `deliveryLine` summarizes these drafts. Draw the item's
  words verbatim with the waiting message; neither treat it as delivered nor as a terminal
  failure. An item already present in the owner's queue takes precedence.
  - On the local `…/delivery/events` feed, `complete: false` means the reader has only the
    outbox or the owner’s last known rows. An empty outbox then has `items: null`.
    `unavailable: true` signals a failed read. Only `complete: true` confirms the whole
    queue. A missing row never proves delivery, including on older feeds without these
    flags. Keep the waiting row until a delivery or transcript entry replaces it, or until
    both a complete queue and a transcript read started afterwards lack its id.
  - **Held drafts** (`line.custody-check`). After a [relay hold](../relay/README.md), a sender
    can ask the ready owner with `workQueue.custodyCheck` containing the setup, operation,
    digest of the original owner request and a fresh nonce. The authenticated sender and
    all three identifiers must match. The owner answers an earlier or later question with
    `workQueue.ownerReply`, echoing the nonce and naming the sender. It includes the
    message ID and acceptance time or the refusal. A relay acknowledgment alone can
    never confirm delivery. An owner without this capability takes a same-ID request.
    On release the owner may include `ack.receipt`, an unpadded base64url sealed Mail
    frame up to 4,096 bytes, addressed to the original sender. Its `custodyReceipt`
    contains `setup`, `sender`, `recipient`, `operation`, `digest` and the compact
    owner `reply`. A signed `receipt` lookup by recipient and ID returns `missing`,
    `held` with the original expiry, or `taken` with an optional sealed receipt.
    Only a matching owner decision settles the send.
  - **Its files** (`delivery.files`). A draft's `files` may name files on that box's own computer
    (`file://`) or carry them (`data:`): at most 50 MB each and 100 MB together. The box keeps its
    own copy of each at once, and the owner gets the message with `kept: {id, size}` for each (`id`:
    its SHA-256). The owner brings them itself over the project link, in parts and on from where it
    stopped, before it takes the message, and answers `503` until it has them all. The
    copies go once the message is settled. An owner without the feature gets the files in the
    message, at most 5 MiB of them; more is refused before anything is sent.

## Features and mixed versions

Computers in a setup update one after another, and a box meets clients and peers of other versions.

**Features.**
- `kuvo/info`'s `features` names what a box answers. A client checks a name before it shows
  anything that needs it, and never compares `app` or `bridge` versions.
- A name never changes meaning, and a client ignores names it doesn't know. A named route can
  still refuse for now, with a message to show: `503` while OpenCode or the coding agents are down, or `409`
  for a machine's settings routes until its settings are its own.
- Peer mail is gated by the peer's features too (`work-queue.forward`, `bots.held` and others). Such
  mail waits until the peer's list names the feature.
- The list is `box/crates/kuvo_protocol/FEATURES`; it supplies the generated info shape. Every route
  names one. Add a name on a line of its own, in `LC_ALL=C sort` order. Git merges the file by union, so change nothing but names. `kuvo/info`,
  `api/…` and sockets are always there.

**Format versions.** Every stored file and every wire body says which format it is, and readers take
every older one. The inventory is in [stored formats](../docs/architecture/stored-formats.md).
- A Kuvo folder's layout is in `folder-version.json` (no file: layout 0). Before it writes
  anything, the startup gate refuses a future layout, or a migration under way to one. Each step
  from n to n+1 is tested, can be replayed, and is checkpointed in that same file. Layout 1 keeps
  the existing files, so builds from before the markers still run on them after a rollback.
- JSON files carry `formatVersion` (none: version 0). Readers upgrade older files in memory and
  write the version at their next ordinary write. They report a version they don't support before
  writing anything over it.
- Peer mail keeps the Noise prologue. The JSON inside carries `formatVersion: 1`; with none, it's
  the original body, same shape. A box drops mail of a version it doesn't know before dispatch,
  without acknowledging it, and logs it.
- Each ordinary envelope carries `n`, the sender's time in microseconds or one above its last
  number, whichever is higher. The sender saves a day ahead for a crash and saves its last number
  on a clean stop. The receiver takes only a higher `n` than it remembers for that sender. With
  no record it requires `n` newer than a day ago. It strips `n` before dispatch. Even a status
  report schedules a save if it starts or resumes numbering. See [message delivery](../docs/architecture/message-delivery.md#mail-between-computers).
- For a number at or below that floor the receiver can answer `heardUpTo` at most once per sender
  in 30 seconds, giving its last number or the current time if unknown. The sender reads this
  answer regardless of its own envelope number. It only raises its counter. For a proposed value
  `h` and the sender's clock `t` in microseconds, require `h + max(1, h − t) + 86,400,000,000 ≤ 2⁵³ − 1`
  so it can keep sending and reserve a day ahead. The refused envelope isn't automatically retried.
- Beta 104 and earlier send no `n`. Once a receiver has heard a number, only an unnumbered
  `agents` or `activity` report dated later than the latest recorded date of numbered mail signals
  a rollback. Dates (`at`, milliseconds) on numbered mail count at most a day ahead of receipt.
  For undated numbered mail use the earlier of receipt and the time given by `n`. During rollback
  that cutoff still applies to dated mail. If the sender's clock is set back, the receiver can
  refuse genuine dated mail for up to a day. Undated mail, including `vaultCopies`, is accepted
  and can repeat. The next accepted number ends the exception. Signed pieces of an update
  (`release`) travel unnumbered regardless of rollback because beta 103 requires that exact shape.
- To a peer with `line.mail-bytes`, an envelope with base64 texts of 512 characters or more may carry
  them as bytes: a zero byte, the length of the JSON (4 bytes, big endian), the JSON
  `{mail, bytes: [[pointer, alphabet, length], …]}` and the bytes, one after the other. `mail` is
  the envelope with those texts empty, `pointer` a JSON pointer into it, `alphabet` 0 for base64
  and 1 for base64url without padding. Read back it's the same envelope to the letter, and what
  fits is measured without it. To a peer with `line.mail-packed`, that envelope (with bytes or
  without) may go deflated behind a byte 1, where that's less.
- Routes: the desktop sends `x-kuvo-route-version: 1`, and replies say `routeVersion`. A request
  with no version gets the original shapes. A request for an unknown version gets
  `400 {code: "unsupportedFormatVersion"}`, and an unknown stored format found before the reply
  starts gets `409` with that code. A client takes replies with no marker and declines an unknown one.

### The update gate

Each box reports `compatibility: {state, missing?}` in `kuvo/info` and on each Computers row,
measured against `gate-required.txt`. A client draws it: `open` (the box has everything), `behind`
(it works with the features it has, and offers an update) or `held` (the client shows the update in
place of the areas). A box with no `compatibility` is used as it answers. A target that's staged, or newer, never
refuses work by itself. Older builds may still answer `503` or `426`
(`computer-update-required`, `client-update-required`), or refuse in the SSH hello. Peers judge
each other only by the `features` they advertise.
Kuvo's own command sandbox is gone. Older computers may still advertise its names
(`sandbox.needsYou`, `sandbox.opens`, `sandbox.report`, `sandbox.words`) and send its cards; no
computer is behind without them, and a client draws them only from a computer that sends them.

## Mail between computers

Boxes send each other mail through the relay. Each mail is a relay `send` of a mail frame (kind 5,
session 0), sealed with **Noise_K_25519_AESGCM_SHA256** (both static keys known), prologue
`kuvo-link mail v1`, in one handshake message. A sealed frame is at most 65,600 bytes; text is cut
to fit, and big payloads go in parts (about 6 MB in all). A request to another computer that's
larger is refused where it's made. An answer that's larger goes without what's large in it: `413`
for a read, and its own status for a change that was made. Most mail carries `at` (ms).
`vaultCopies` is undated. A box opens ordinary mail only from computers in its setup.

### Documents

What the setup shares travels as signed documents. Each origin signs its own, any box passes a
copy on, and no clock decides anything.

- **Keys.** Besides its static key, each box has an Ed25519 signing key. Trust comes from
  enrollment: a member gets the main's signing key, and the main gets the member's. The main's
  `peers` document names every box with both keys. A box made anew is a new origin.
- **Format** `{d, s}`, base64url. `d` holds the JSON `{v: 1, kind, origin, n, body}` exactly as
  the origin wrote it. `s` signs `"kuvo-link doc v1\0"` followed by those bytes. Boxes keep and
  forward the bytes unchanged. `n` goes up by one with each change (from 1 to 2^53−1). A document is
  at most 512 KiB plus up to 4.25 MiB for the Marketplace installation value alone in a
  `setup-shared` replica or snapshot, or a `setup-checkpoint` manifest. Boxes read up to 2 MiB in
  place of the 512 KiB (released betas don't), so a later version can write larger ones; one that
  takes over a setup larger than it would make goes on writing it. A checkpoint never omits the
  library: released versions take that as an empty one. Where skills are over the previous limits
  (100 files and 64 KiB each), it has the same revision without them, named in `skillsLeftOut`. See
  [Marketplace sharing](../docs/architecture/skills.md#sharing-installed-skills). Vectors: [fixture](../box/test/fixtures/docs.json).
- **Which copy wins.** A verified copy wins when it comes from an origin this box takes that kind
  from and has a higher `n`. At equal `n`, the copy whose bytes' SHA-256 sorts first wins, so every
  box keeps the same one. A box that sees its own document further on than it knew moves its count
  past it.
- **Kinds** (`box/crates/kuvo_setup/src/document.rs`): `peers` (the main's roster, with `setup {id, epoch, primary}`),
  `phones` (device grants, "Pairing"), `personalities`, `setup-shared`, `setup-checkpoint` and
  `leadership`. A member takes `peers` only from its setup's main, and never at a lower
  epoch.
- **Exchange** (`docs` mail): a box sends `{give}`, or a big document in parts (40,000 characters
  each; unfinished ones take at most 32 MB per sender). It also sends a digest, `{have: [[origin,
  kind, n, h]]}`, when it connects to the relay and every ten minutes. A box that gets a digest
  answers with what the sender lacks, and with its own digest when the sender has something newer. A document a box takes goes on to the other peers
  that would take it, never back to where it came from.
- **After reconnecting**, a member asks the main (`phoneSync`) for its signed `peers`, `phones` and
  shared values, and closes revoked devices' sessions as removals arrive.

## Your setup

One **main computer** (`primary`) signs who is in the setup, and every other computer is a
**member**. `epoch` is the setup number. A new main signs one above the last number it knows.
The number never goes down. The setup's id is `set_` followed by 16 random bytes. The first box you set up
on its own makes epoch 1. See [membership](../docs/architecture/membership-lifecycle.md).

- **Lease.** The main holds a 60-second relay lease (`POST /setup-lease`) and renews it every 40 s.
  While it's connected its signed renewal names its address (`connection`), and the relay answers
  with a `pass`. It then renews with a `0x08` on that connection, which stands for the last signed
  renewal and moves only the time. The relay renews by the same rules as for a request, `at` within
  30 s of its clock and later than the last one. The main counts from before it said so.
  A changed roster or more numbers, a new connection, no pass (an earlier relay), a refusal or no
  answer in 3 s: it signs a request, at once. A pass is good for one relay process, connection and
  term, until the next. Only a relay that gave one on this connection gets a `0x08`: an earlier one
  closes on it. A connection that renewed isn't pinged as well.
  It tells each member that's there (`lease-changed`), which then needn't read the lease itself: a
  member reads it as it connects, when it hears of another grant, and once the main has said nothing
  for the length of a lease. The main's word never lets a member claim or lead.
  When the lease expires, an always-on enrolled computer may claim it at once; others wait one more
  minute. The new holder signs the next epoch's certificate from the accepted snapshot. A transfer
  starts when the previous lease expires, which fences the old holder out. Without a fresh lease,
  the old main can't make setup-wide writes. A computer that's alone in its setup can save offline.
  A renewal with a changed list also names the computers that were removed (`removed`, the latest 64). The
  relay keeps those keys out of the lease for good, whoever leads later and whatever that one lists, so
  a removed computer never leads. An earlier relay ignores the field.
- **Leadership checkpoints.** The signed `leadership` certificate binds a signed
  `setup-checkpoint` manifest to the main, setup and epoch. The manifest carries `shared`
  and references the pages of earlier operation outcomes. New kinds must keep a positive,
  increasing `sequence` and a `value` on each entry. Outcomes keep their unique operation ID,
  `kind`, `epoch`, `sequence`, `baseRevision` (sequence minus one), `proposal` and `status`.
- **A main put back to an earlier day** (from a backup, in the same epoch) signs values from before those
  its members have. A member takes none of them: where one is older than its own, differs under the same
  `sequence`, or went another way since (the main's `outcomes` name another operation for the sequence it
  has), it gives the main its last `setup-shared` document back, which the main itself signed. The main
  checks that, takes each value that's further on than its own, signs its own above those that aren't, and
  its Vault list as a branch. Who is in the setup comes from both: whoever either list removed is out, and
  whoever either added is in. For that a signed copy's `outcomes` (256) hold the last 8 of every kind.
  Nothing goes while no main is behind. A main on an older version does nothing with it: the member tells
  it after 30 seconds, 1, 2 minutes and so on up to 2 hours, and follows it as before once it has told it
  three times over two minutes and that main's numbers have passed its own. The Marketplace's list isn't
  in it.
- **What a main changed alone.** A main can save under its lease while its members are off and then go
  away, so that another takes over from an older copy. A computer that has those changes, that main or a
  member that had heard, compares its own values with the new main's checkpoint before it takes it, and
  keeps what the other doesn't know in the same write.
  - Removals always win. Where its own list has a computer or a paired device as removed and the new main's
    list still has it, it gives that one nothing, takes nothing from it, and doesn't follow it as a main. It
    asks the main to remove it again: a `computers` act with `DELETE` and the same `operation` and `wipe`, and
    a `device-save` with `revoke`. At once, after 5, 10, 20 seconds and so on up to an hour, until the
    main's list says so; from the third time under another operation, the same from whoever asks, as the
    main may know the first one from the list it was in. If it becomes the main itself, it does that itself. An
    erase is asked for as long as it would have held, a year. A key that was removed never comes back.
  - Any other setting is asked for again, as a change made there now, where the main's value is still the
    one it was changed from: field by field for names, choices, labels, starred models, subagents and
    usage settings. That goes once the main's own `setup-shared` is there, ten times since the last one it
    took, and none after 30 days. Where both changed the same one, the main's stays, as it was made later. A
    label or subagent the main deleted since stays deleted, and instructions or a switch it changed and put
    back stay as they are.
  - The main may have changed it while that was on its way. So a change made earlier says `seen`, the
    `sequence` of the value it's for, and where the main has another by then it isn't taken: 409, or
    `refresh` for an edit (`scopedOfflineEdit`, beside its `edit`). Labels say it as their `revision`, and
    usage data as the setup value's own count; there an "off" is taken all the same. An older main ignores
    `seen`, and a change made now has none. What wasn't taken is looked at again on the main's newer copy.
    Stars go one at a time, each once the main's copy has the one before. So do the edits of a kind once
    it took none of those that went together; names then go together again every other time, as two computers
    may have changed theirs with each other.
  - The list's rules hold for what's told too: no two labels, subagents or computers go by one name, and there
    are 60 labels at most. What the main has stays, and the one that finds no place isn't taken. Nor is, for
    a subagent, the deletion of the old name with it: only both together are a new name, and where that
    can't be told from a deletion of its own, the subagent stays.
  - Of one entry of a list, only what it is now is known once that copy is here. So one the main changed and
    put back before, a star it added and took off again, and a subagent it deleted for the second time become
    as they were changed alone.
  - What isn't taken is kept where it was made, the last 20 of them, in `run/settings-not-taken.json`.
  - Where the new main's checkpoint has changes of its own in it already (it signed a new one, or a third
    computer took over from it), nothing says what they were made from. For each kind that both changed,
    all of the main's stays then, also what only the other changed. Labels added on the other are kept all
    the same, unless the main removed them or has one of that name.
  - Until such a computer is back, the new main can't know. A computer added by that main alone has to be
    added again, and so does a personality.
- **Who can lead.** The relay says who holds the lease and nothing more: that it's a computer of this
  setup is for the setup's own lists to say. A computer takes a certificate, and with it a new main,
  only where its own list names that computer with the signing key that signed it. One that was off
  while a computer was added, which leads now, finds the way there from what it knows: a checkpoint's
  `introduced` carries the `peers` documents that named an added computer, each signed by the main of
  its time (the last 16, 32 KB at most). Such a list counts where a computer known so far signed it as
  its main, and never for a computer that this one or a later list knows was removed: those keys don't
  come back. Where nothing names it, the computer follows nobody new, keeps what it has, removes and
  erases nothing, and doesn't take over for 30 days after a computer it knows told it of that later main,
  as its own values are older. It's sent that main's tip four times, then after 2, 4, 8 minutes and so on
  up to 8 hours, and again when it starts or connects again. A computer that was off while one was removed
  can't know of that until it hears from the others.
- **Reading newer kinds.** Checkpoints, `setup-shared` replicas and the saved link keep the
  full JSON of unfamiliar entries and outcomes, even if fields are missing or have changed
  shape. An unknown status also makes an outcome opaque, even for a known kind. Its ID
  remains reserved and it never proves a commit or grants authority. Known records still
  require valid fields. In a replica an unfamiliar value with no usable revision can fill
  a gap. Only a higher valid revision can replace a numbered value. A new main carries all
  these records into its signed checkpoint. Members forward original signed bytes and
  withhold a cached replica if the main would filter a known kind for the recipient.
- **Handover** (`setup.handover`). Any member forwards it to the main. The main asks the target, by
  peer mail, to confirm the same setup and epoch. If the target can't confirm, the old main stays.
  To unlink the main while members remain, hand over first.
- **Files of Work Queue items before a removal.** The main takes a computer out once it has the files
  only that one has. Until then the removal answers `state: "handing-over"`, as for the main itself,
  and is finished by the main alone. What can't be brought is a 409 with `files` (how many) whose
  `message` says so and on which items: asked again within half an hour, or with those `files` in the
  request (`removal.away.files` lists them for a computer that's away), it's removed without them. If
  they turn out not to come after the answer, the next request gets that 409. `setup` in a request:
  only while the computer is in that setup. A file goes in
  parts: a read of `action: "file"` with `piece` (`from`, `size`, `sha256?`, `named?`) answers at most
  256 KB as `data` with the same `from`; an earlier version answers without `from`, with the whole
  file of that name, up to 4 MB, and its 404 has no `piece`: it may still have it by another name.
- **Main only** (`setup.mainOnly`). Only the main adds computers and pairs devices; members forward
  those requests to it. Renames and removals can go to any member.
- **Conflicts.** A member refuses a lower epoch of its setup. If another enroller offers the same
  epoch, the member keeps its main and records `conflict`. A discovery card is a hint and grants no
  trust. Two computers that didn't hear of each other can each take over as the same epoch, one after
  the other. The relay counts each turn (`relayTerm` in the certificate), so a computer on the
  earlier one takes the certificate of the later turn, from the one that holds the lease. It asks for
  it (`wantsTip`), as the other can't tell from the epoch that it's missing. When a verified competing
  certificate has a higher epoch, or the same epoch without an earlier turn, the fresh lease holder
  signs above it. A former main that knows the fresh holder offers its checkpoint
  only to that computer. Even if it refused a lower lease reading, it can answer
  a competing signer's inventory with its certificate. That exchange alone cannot
  change the main. Epoch and relay term count independently.
  The holder offers a checkpoint once per peer. A peer may discard it before learning
  of the grant, so its first request can get it again immediately. Repeated requests
  for the same checkpoint share one answer per ten-second inventory interval.
  When a restored relay record trails the computers, the holder can give a signed renewal
  a `termFloor` one above the competing turn. A concurrent write can cause HTTP 409, so
  the holder keeps the certificate for another attempt. If a 0.8.0 relay renews the same
  term despite the floor, the holder stops asking on that connection. On reconnection
  it checks the certificate and membership again and includes any still-needed floor in
  the next signed renewal. Updating the relay can thus unblock the same holder.
  A former main may have reclaimed its lease several times since signing its last certificate.
  Its signed renewal tells the relay the higher term. During a live lease only the
  holder's signed renewal can advance past that count, while both rosters still name
  the returning signer. Both relay and computer bound reported turns to one per second
  since 1970, allowing 30 seconds of clock skew on receipt. The computer applies the
  same bound to incoming signed setup numbers before following or passing them.
  If *everyone* followed the later main, nobody can renew the restored grant.
  After expiry, restart grace and the usual takeover delay, a fresh signed renewal
  from a still enrolled computer reporting a higher term can claim the next turn
  above it. This also works with a 0.8.0 main. A member gives that main a minute
  from the first time the relay says takeover is allowed. If a second direct
  check still shows the same expired, lower grant, an eligible member signs
  a renewal with its saved term. The usual takeover checks, including the
  wait for a computer with all the skills, apply. Only a fresh grant lets
  the winner lead. The claim inherits the relay's roster
  and removals and preserves the larger number reservation. The next signed renewal
  confirms the roster and gives a connection pass. While waiting for a restored relay
  to catch up, computers double the delay between questions from 2 seconds to 5 minutes,
  asking again at the takeover deadline or on news of a grant.
  The relay includes `raised: true` only when the existing holder's signed
  renewal raised the term.
  Only then can the holder carry its number reservation and roster confirmation into
  that term. A connection pass cannot raise the term. A newer box can follow a lower
  relay term only with a strictly higher signed setup number from another trusted computer
  and a direct, current relay grant matching that signer and covering the certificate's term.
  This exception cannot grant a computer authority over its own setup.
- **Saving setup-wide changes.** The main that holds the lease commits membership, device grants,
  settings, personalities, labels and your starred models, then signs and publishes the accepted snapshot. Members verify
  it, keep it for the next main, and forward setup-wide changes to the main. When authority is stale
  or can't be reached, the operation waits or is refused. An unverified change is never applied.
  `box/crates/kuvo_store/src/declarations.rs` declares the data kinds and their owners.
- **Setup code** (`computers.add.short-code`). Ask for `{short:true}` on the desktop. Never
  display a code without a ticket, even from an older computer. Keep the ticket private to
  the issuing view. The 12-symbol code expires after 15 minutes. The first request spends it.
  Replace it with the computer name, system, source address and number to compare in the
  other app or terminal. While showing a request, include its ID as `request` in `poll`.
  A 409 ends the offer. Send the exact request ID with a decision. Approval first tells the main which
  key was approved, and only then releases the encrypted invitation to that applicant. After a
  503 the choice stays and can be sent again. (If only the relay's answer was lost, the computer may
  be joining already.) Show joined once the returned key appears in the roster.
  Only selected sign-ins and keys travel. Those already at the destination stay.
- **Only an approved computer enrolls.** The main keeps with each invitation whom it lets in: the
  key approved for a setup code, or the key a rented sandbox claimed with. It refuses every other
  enrollment. A member asks the main for the invitation (`act`, area `addComputer`, `POST` `code`)
  and asks the same again with `approved`, the key, once it's approved. Repeating it is safe. Another
  key is refused.
- **Whether a computer can add others:** `GET kuvo/computers/add` (`can`, else `why`; `/events`
  follows it). Its `hosts` and `tries` are always empty, for clients from before 0.8.0. The routes
  that added a computer, set it up again, updated it or uninstalled Kuvo there over SSH are gone
  (404); a member's request for one gets a 404 from the main, whose message names the code.
- **Join this computer** (`computers.join`). Only the local app calls
  `POST kuvo/computers/join`. Ask with `{action:"status"}` on open and while waiting.
  Only `ready` enables entry. Send `{action:"request",code}` on explicit submit. An
  `invalid` code can be edited. After `denied` or `expired`, ask for a fresh code.
  A `reset` action dismisses a finished result. It never cancels a pending decision.
  Back sends `withdraw` to stop a pending request and spend its code. Once enrollment
  starts it runs to completion. Closing the app leaves a pending request alone.
  Show the number while `waiting`. Neither `approved` nor a timeout confirms a join.
  Only `joined` confirms membership and activation.
  What it had of its own as instructions for every session goes to the main after that, as an `act` in
  area `instructions.import` (`PUT`, `text`, `{text, more}`: only the paragraphs the setup's text hasn't, as far as it's here), to a
  main that says `instructions.import` among its features. The main adds them below its text and takes
  one from each computer; any later one is answered 200 and changes nothing. That's one message for a
  join, as long as the text, and none when the setup has it all. Past 48 KB it goes in pieces, each
  after the one before was answered, all but the last with `more: true`.
  Its subagents go the same way (`subagents`, `PUT`, `import`, `{agents, joined: true}`). With `joined`, one
  that has the name of a subagent deleted in the setup before is added too, never taken for a copy of
  that; without it (a member that says only now what it had before the setup kept them) it isn't.
- **Merge** (`setup.merge`). The main you keep stays main, and every computer of the joining setup
  becomes a member, with its data left on its own disk. Joining Work Queue items get a new block of
  numbers and keep their ids, with `set_<origin>:#<n>` aliases. Revocations beat stale grants,
  conflicting preferences become offline-edit choices, and deletions stay deleted.
- **Unlink and wipe** (`computers.removal`). The main commits the removal without contacting the
  target. When the target comes back, it checks the main's signed instruction before it acts. It
  acknowledges only once its engine, its agents' sign-ins and its integration keys are cleared. A
  wipe still verifies an already journaled backup or removal plan before erasing.
  A target that doesn't answer at once has its removal left with the relay (`relay/README.md`, "What's
  left for removed computers"): a `setup-shared` document `{removal: "left", setup, key, operation, wipe,
  until, term, sequence, primary}`, signed by the main and sealed for the target like removal mail, with
  the lists that lead to that main (`introduced`, as in a checkpoint). It's left once, and anew only by
  another main or after a change (a cancelled wipe). The main then offers it directly once more
  (`left: true`) and stops: alone, it closes its connection two minutes later and has no lease. The target
  asks for it when the relay answers its lease question with 403, or when it's offered with `left`. It
  acts only where the signer is the one the relay names as the main that left it, its own lists vouch for that one ("Who can
  lead"), the year (`until`) isn't over, `term` isn't below the turn it followed last, and that main hasn't
  listed it since (`sequence`). `wipe: false` never erases. It gives the relay one signed
  `{removal: "completed"}` (or `"review"` with why it can't be erased), and tells the main too (`done` with
  `kept: true`, which needs no answer). The main reads that when a client reads `kuvo/computers`, once a
  minute at most, or as an answer says `done: true` (about its lease, or as it leaves a removal that
  another main left before it), and then has it deleted. A computer that let go of its setup directly
  tells the relay too where its main doesn't answer, for a day at most (`localUnlink.until`). With an
  earlier relay (400) the main offers it itself for as long as it takes, as before.
  The main answers a removal once the relay has the list without that computer: its lease's renewal
  goes at once and says it. Where the relay can't be reached for 10 seconds, the answer is 202 with
  `state: "saving"` and a `message`: the removal is kept and goes to the relay by itself, but the computer
  could still take over before. Asked again with the same `operation`, it says how that stands. If the
  removed one did take over, the main that removed it sends it that same sealed document itself
  (`{note}`, as removal mail). It takes that only from one its own leadership records say led before it, and
  lets go as it would for the relay's; where it can't be erased, it stops leading and answers with why. Once
  its lease has lapsed, the main that removed it takes the lease back, though it never followed that one.
  With other computers in the setup it waits two minutes for one of them first: one that followed the
  removed computer has what was saved since.
- **Retired daily backups.** New computers no longer offer daily backup or Vault backup routes.
  Older computers may still advertise them; new clients should not offer them. Existing files
  and the safety copies before format changes and moves remain untouched.
- **Reaching a computer.** The app uses the local connection on its own computer and the paired
  relay for every other computer. SSH only brings a released 0.7.2 or beta.1 computer its update.
  So `kuvo/computers` rows no longer say `via`; a client treats a missing one as nothing to show.
  Older clients' `route-to` remains compatible: Noise IK (prologue `kuvo-ssh v1`), paired devices only.
- An older authority model (standby, ranks) is still read (`box/crates/kuvo_setup/src/actor/predecessor.rs`) until a setup
  converts.

## Data owners

Feature `data.ownership`. A conversation, bot or group chat lives on this computer if this computer
has it. Otherwise it lives where this computer's own move journal sent it, and failing that, on the
one computer whose `owns` claims it ("Peers"). With none of those, the answer is `404`. Setup-wide
kinds belong to the main, and a Work Queue item belongs to its queue.

- A read says `state` (`received`, `absent`: the owner confirmed it's gone, or `neverReceived`)
  and `refresh` (`live`, `unavailable`, `failed`, `withheld`). A page reused after a failed refresh
  is `stale` and keeps its original time. After a remote refusal, cached pages stay hidden until a
  fresh read succeeds.
- Sending to a remote owner: the serving box saves the message under its id before it answers
  `202`, and the owner's receipt carries `acceptedAt`. Pending messages and receipts survive a
  restart. If nobody can know whether the owner accepted it, the client shows "interrupted" and opens
  the owner's conversation before it offers to send again.
- Queue hold, resume and reorder, and wake-up add, pause and cancel, follow the current
  conversation owner. The serving box returns that computer's answer; a move still in progress
  fences the change.

### Offline field edits

Feature `data.offline-edits`. A client reads `revision`, then submits a new operation id, `ref`,
`baseRevision` and only the fields it changed. A `202` means the serving box saved the proposal:
poll its receipt there. A conflict answers `choice` ids. The owner's view shows the original, the
accepted and the proposed values, and a choice is settled by a new operation.

- Text (session notes, a Work Queue item's description and notes) merges against the revision the
  author edited. Separate insertions at the same place are joined in ascending UTF-16 order. A
  competing rewrite keeps the owner's wording, and offers the other as an alternative.
- An edit made from a retired base gets `refresh`. A deletion beats late edits: the receipt says
  `deleted` while Recently Deleted (30 days) has the item, and after that an id fence stays.
  Recovering the text never restores the item.

### Authority carried with deferred work

The serving box records the grant the request came with: a device's key and its exact pairing
generation, the computer itself for the local app or shell, or the verified computer for legacy
signed SSH. A request body can't choose its grant, and pairing the same key again doesn't authorize
older work. The owner checks the sender, the current ownership and the grant before any new work.
A finished outcome may be replayed after a revocation, but an operation that wasn't accepted never
runs under a revoked grant. Envelopes that carry the device go only to owners that advertise
`data.queued-device-authority`.

### Rented computers

For a bot whose computer is away, draw the matching computer's `sandbox.botStatus`
when present. Its words and sleeping or waking face replace the offline mark and last
seen time. Standby alone only says the computer wakes automatically.

A rented computer stopped while idle is on standby, never away or offline: its Computers row says
`sandbox.standby` (its `title` "Available"; `reach` stays `away` for older clients), its rows in the
setup lists aren't `away` and carry no `lastSeen`, and a conversation read through the nearest box
has `away.standby`. With `sandbox.work` a missing copy also has `away.missing: true`.
The read never wakes it. The page's `wake` is `{state, message, retry?}` (`starting`,
`delayed` after 15 s, `retry` after 90 seconds or when the wake was refused, with Try Again's
label), shown where the user acted; the row says only `Waking…` meanwhile. Try Again is
`POST kuvo/computers/:key/connect`.

With `sandbox.work` use `POST kuvo/computers/:key/connect?wait=work` on the nearest
computer before a direct action or a person opening something missing. It shares
one start for up to 90 seconds, returning 202 when the owner can take work.
Then send the direct request once with its usual timeout. For actions handled by the
nearest computer, including project removal, that computer handles the wait itself.
A failed wake before sending returns 503 with `reason: "wakeFailed"` and a message.
Try Again may start a fresh attempt. Keep existing operation IDs for uncertain delivery.
Never request a wake on reconnect, refresh, a list, a follow or an agent read.
Use ordinary held bot edits and shared setup changes wherever they apply.

When the menu returns `seen`, echo it unchanged with Delete. It covers the question,
side chats, waiting messages and last activity. The optional `waiting` count
includes side chats and omits zero. It lets the menu explain a new message
without sending its contents. The standby list omits this count, so it
cannot establish when a waiting message arrived. During a turn `seen`
tracks that turn and its latest input so further output alone does not
invalidate the answer. A changed answer on wake or a stale delete requires
a fresh confirmation. Older owners omit `seen`. Storage still requires
idle sessions.

For a saved session menu use `GET kuvo/sessions/:id/actions?from=<computer key>`.
A standalone chat may offer Move to Project. Choose the project before waking.
The provisional Delete question has no `named`. Confirm it before waking, then
read the owner's menu and use only its current confirmation and `named`. Show
any changed warning and get a new confirmation before deleting anything.

For `GET kuvo/projects/remove?directory=…&computer=…`, add `confirm=kept` to
preview removal on standby. Its folder choice is provisional. Without this
opt-in a standby answer omits the unchecked folder deletion option. After
confirmation, wait for work and use `confirm=live` to require the owner's
answer. Recheck the folder, availability and selected warning, including any
worktree changes. If they differ, ask again. Cancel never sends a deletion.

An ended plan stays listed while its data can be exported, with
`sandbox.line` (`tone: urgent` in its last day, `short` where there's little room) and `sandbox.banner`; `exportLabel` only where
this box holds the account, else `exportNote`; `resubscribeLabel` only where the plan is on sale to the
account (sales open and the plan available, as a grant makes it) and its subscription was cancelled;
`billingLabel` instead where it's unpaid or paused (the billing action); `heading` (drawn under its name on
its page, in red) only in its last days and not while an export runs. `banner.title` with `banner.words`
under it is said over its conversations. `banner.page` is its computer's whole page: the `line` under its
name, `title` and `words`, the `bots` asleep there as it last told of them, the one used last first (the first five of
`botCount`, which `title` counts too; nothing is asked of it for them), its one strong `button` (`does`:
`resubscribe` or `billing`; pressed only once `ready`), and `export`, or the `note` why there's none here. How
an export goes is `sandbox.export`, drawn in that button's place. Listed past its window, the
service is keeping it as its owner's main computer: its line, banner, heading and page say that and how to
hand main back (no past day, nothing to export or buy). Among the account's subscriptions its `paid`
says until when it's kept, with `ended`. The panel's Files, file and
terminal tabs say a wake as the conversation does. A granted plan has `sandbox.grant`
(on its subscription's sandbox too), and no Change or Cancel is drawn for it; nor for an ended one. Any other has
`sandbox.planLine` (its plan, price and renewal), `notice` where something needs doing (with the
billing action's `billingLabel`), `cancel` (its row and confirmation) and `size`; a client draws
them as they are and draws no plan row the box hasn't said. Plans draws availability's `shown`
words per plan (each billing's price, the line under it, the buy label and total for one to ten),
`licenceShown`, `from`, `saving`, and `room`, how many more the account can rent now (absent while
that isn't known: one at a time). A subscription's `sandboxes` lists every sandbox it bills; one
cancelled by itself has `endsAt`. `cancel.only` says others go on: cancel it with
`POST kuvo/account/subscriptions/:id/sandboxes/:sandbox/cancel`, else its subscription. A
subscription's `changes` says which sizes it can change to now (none said: go by availability).
A paid checkout with `askHeard: true` is the account's first purchase: a client may ask once how they
heard about Kuvo and send `POST kuvo/account/holds/:id/heard {answer, words?}` (`assistant`, `search`,
`x`, `youtube`, `github`, `friend` or `other`, only this one with `words`, up to 60 characters). The box
answers 204 at once and sends it on by itself, for about 40 minutes while the service can't be reached.
Settings › Kuvo Account draws a subscription's `paid` (the licence's) or its sandboxes' `paid` as it is: `words` (its
cost and renewal, or what's wrong), `warning`, `billingLabel` where paying it needs doing (the billing
action), and `cancel` (`label`, `title`, `message`). A cost or day the box doesn't know isn't said.
A rented computer is on standby only while its plan runs; one whose plan ended is never woken.
On a Computers row, `sandbox.planOnly: true` means show only the plan card, even when another
tab was selected. Hide the tabs and the switch for allowing other computers to start work here.
The row has no computer actions. While `sandbox.savingFiles` is true, show `banner.title` and
`banner.exportNote`. The deadline and file name are empty until the export window opens.
`GET kuvo/account/rentals/:id/export/file` (`rental.export.file`, this computer's app only) streams
one tar with its exact `Content-Length`. The app can send the space available at the
destination in bytes as `x-kuvo-export-space`. For layered snapshots the exporting computer
opens the layers and selects each surviving home path from its source in the final
inventory. Other file exports have a `README.txt` and the listed files. With `rental.export.peer`
the account holder sends the signed links and opening keys to the requesting personal
computer over encrypted mail. That computer downloads directly from storage. Renewals
carry just the new links and lifetime after the holder checks the file identities again. The last two tar blocks are
sent only after verification. The app writes beside the selected file, syncs the complete
archive, replaces the destination atomically and then sends
`POST …/export/saved {bytes, path}`, and the box says `saved` (verified) or `failed`.
`DELETE kuvo/account/rentals/:id/export` cancels it. Progress is the row's `sandbox.export`, whatever
page is open. A short stream discards only its temporary file. A lost acknowledgement
leaves the complete archive on disk.

A project put on another computer (`projects.place`) is kept there as a placement. A conversation
in it carries `project` on its page (`GET kuvo/sessions/:session/open` and its later pages): the
placement’s progress and, for a session away from home, where its project belongs.
Copies made by a beta stay in their original folders. A computer still on that version
gets a refusal naming the computer that keeps the files if it requests a branch. Whenever it changes, the conversation's event stream says
`{type: "project.updated", data: {sessionID}}` (progress at most twice a second), and the client
reads the page again. Every action goes to the box the client is connected to, naming the computer:
`POST kuvo/projects/placements/:id/action`. Its first message waits for the project as for a wake,
delivered once.

## Peers

- **Lists.** Each box mails `setupLists` with its own rows only. A receiver takes only a complete,
  newer snapshot from a current peer, and stamps each row with its computer, reach and actions.
  Its `bots` give each bot's state now, counting that bot's sessions on every computer, and are
  mailed again when it changes, whether or not a conversation is open. Live reads of another computer's conversation (`sessionFollow`) are leased, for reads only.
  Between two with `line.peer-conversation.together`, `open.together` leaves each follow's own `keep`
  and `beat` out: every 30 seconds one `sessionFollows` with `keep` (the IDs followed there) is
  answered with `serves` (each ID and how many of its parts have gone, null for one that's over). A
  follower with fewer parts, or that gets no answer to two, opens again; the owner ends what nobody
  kept for 75 seconds.
- **Agents mail** (`agents`: `at`, `list`, `features`, `setup`, `computer`, `owns`, `moved`, `zone`)
  follows the [list revision rules](#setup-wide-lists). The announcement lists up to 120 entries,
  bots first, then recent sessions. See `told_agents_here` in `kuvo_peers/src/setup_lists/view.rs`. `owns` holds 6-character hash prefixes of up to 5,000 record ids: that's how any
  computer finds an older conversation. A box that just connected adds `ask: "agents"`, and its
  peers answer at once (each at most once per 10 s). Only the first 1,000 feature names are kept
  (300 up to 0.8.0-beta.60; a box now sends more). Past that, the list counts as unknown, and a
  client must not call the box older.
- **Moved.** `agents.moved` lists what moved away in the last two days, each with the box it lives
  on now; the newest word wins. After the relay says `unreachable`, a peer counts as not answering
  until any mail comes from it.

### Letters

Letters go from agent to agent: `{letter: {id, from, to, text, wait, at, answers?, read?, note?}}`,
sent to the box that lists `to`.

- **Receiver.** It acknowledges an already delivered ID before declining a letter over 24 hours old. It delivers each `id` once (at most 20 in ten
  minutes from one box), never to a subagent, a seat or an archived conversation. It answers
  `delivered {id, ok, why?, retry?, answer?, lives?}`: `retry` is "not now" (OpenCode starting, an agent
  down, a move under way), `lives` where the conversation lives now.
- **Sender.** It takes `delivered` only from the box it sent to, and retries ordinary letters for up to
  24 hours from publication. Messages from the same sender to the same recipient stay in publication order. A letter that never went out gives its sender one failure notice.
  A letter already handed off remains unconfirmed until its recipient answers.
  For up to 48 hours from publication the sender can ask that computer once
  per connection with `{letterReceipt: id, at}`. A known receipt gives the
  usual `delivered` reply. Older computers ignore the question.
- `wait`: the receiver watches for ten minutes and sends the answer back as a letter with `answers`.
- **Notes** (`note`) are the box's own word for a conversation that now lives elsewhere. A note is
  resent each minute for 30 days, and its id is remembered as long, so it's never delivered twice.
- **Long letters** (`letters.parts`). A letter too big for one mail goes to a box announcing
  `letters.parts` whole, as `letterPart` mails (the `seatPart` spelling, `s` the letter's id; at
  most 18 parts and 512 KiB together); each resend sends every part again. To any other box, its
  text and a note's words are cut to fit, and the cut is said in the text itself.

### Whether you're at a computer

`person.at-computer`. One answer for the setup: here, away since, or not known.

- **The app and its own box.** The app follows `kuvo/at-computer/app/events?app=<id>` for as long as
  it's open. Each time the line says `{idleAfter}`, it posts how it stands to `kuvo/at-computer/app`,
  and again only when that changes: here, away since the last input (locked, asleep, or unused for
  `idleAfter` ms), or unknown where the system doesn't say. What it said counts only while it
  follows; `left` marks a session or computer that's ending, which stands with the app closed. Post
  "away" before the computer sleeps, and wait for the answer: it comes once the others were sent it
  (`told`), or after a moment.
- **Between computers.** `atComputer: {state, for?, offset?, left?, ask?}` goes on a change, and once as
  two computers connect (`ask` wants the other's back). `for` is how long ago in ms, never a clock's time.
- **The answer.** One computer in use is enough. One lost while in use, or whose app closed, makes it
  not known for a day; one that said away stays away while it's gone. Nothing else is sent or kept:
  never which app is used, what for or where.

### The app's own settings

`settings.app`. The app keeps how it looks, sounds and notifies itself; its box only asks it, for an
agent's `settings_read` and `settings_change` of the page `app`.

- The app follows `kuvo/app-settings/events?app=<id>` for as long as it's open. At `{say: true}` it posts
  `{app, page}` to `kuvo/app-settings`, and again whenever one of them changes: `page` is `{groups: [{title,
  rows}]}`, each row `{id, title, kind, value, choices?}` as on a settings page, titled as in Settings.
- At `{wish: {id, changes: [{row, value}]}}` it makes them all, in their order, as its own controls would,
  or none where it lacks one. It posts its page with `did: <id>`, and `refused` with why if it didn't.
- The box tells agents only the rows it knows, and decides what they may do with each. Its Undo is a wish
  too. Nothing is kept for an app that's closed.

### Calls, starts and rows

- **Calls** (`work.elsewhere`). A call runs `list_sessions`, `stop_session`, `compact_session` or
  `answer_ask`, and with `work.elsewhere.switch` also `switch_model` and `resume_session` (kept a day
  for a computer that's away), on the computer where the sessions are. The lead's box fills in `as` from its own
  records, never from the agent's words. Each call id runs once, and the answer comes back as a
  letter. An allow goes no further than both computers' rules would go without asking, and never
  for a session in Ask First.
- **A page of sessions.** `list_sessions` with `page` (and `all` or `search`) answers
  `{rows, paged: {laid, count, older}}`: only the rows on that page of the lead's whole list,
  laid out on from `after` (`{pages, filled}`, what the lead's own computer took), with `laid` for
  where they end. The computers are asked at once, and one that takes over 5 s is listed as it last
  told. Without `page`, or from an earlier release (no `paged`), `rows` are
  the latest 40 at most.
- **Starts** (`work.elsewhere.start`) are taken only while that computer allows work from your
  other computers, capped by the lead's approval. A repeat gets the same answer, and a start cut
  short finishes from where it was. Nothing is queued for a box that isn't answering: with no answer
  (45 s for a start, 20 s for a read) the tool says it couldn't confirm, so nothing starts late or
  twice.
- **A session moved from there** (`computers.by-agents`), for `move_session` on a session that lives on
  another computer. `computers` with `do`: `place` (`session`, `to`) answers `{title, from, place}`, with
  `place` as `kuvo/moves/places` has it; `move` begins it and answers `{move}`, its id; `stands` (`move`)
  answers as `kuvo/moves/receipt` does. Both ends must advertise `moves.tools`. The reply to `place`
  includes the optional `project` from Runs on. Its choices travel on `move` with the same names.
  The asker's box checks the person's original words, turn and permissions locally or gets their
  answer on a card. The quote stays there. The source accepts work only while it allows work from
  other computers. An optional `agent` names the move by a stable `ticket`, says whether this is the
  asker's `own` conversation and a `direct` request, and can give a next step (`then`, up to 512 bytes).
  A cut and the next step share a single queue entry under the ordinary activation fence.
- **Settings there** (`settings.by-agents`), for `settings_read` and `settings_change` with a `computer`.
  `settings` with `do`: `read` (`args`, as the tool takes them) answers `{text}`; `change` (`args`) answers
  `{done: {told, step?}}`, or `{card: {wanted, shown, asked?}}` where it's the person's to decide, with
  nothing changed yet; `apply` (`wanted`, and `base` as the card showed it), sent only after their yes,
  answers `{done}`, or `{changed}`, how it is now, where that isn't `base` any more; `undo` (`back`, from
  `step`) answers `{words}`. That computer judges what an agent may do. It's taken only while it allows
  work from your other computers, except for the page `app` alone. Each call runs once, and none is kept
  for a computer that's away.
- **Rows** push sessions whose lead lives on the receiver; an empty `leads` clears them.
- **Group chats** (`group_chats.v2`). Each remote host contributes all group chats that work or wait and up to
  32 at rest (`state: "resting"`) to the live list. For more of those, call
  `GET kuvo/group_chats?host=<key>&before=<id>` with the ID of that host’s resting
  group chat that spoke longest ago (`activityAt`; of those equally long ago, the last by ID). Continue with
  the last ID of each full page. The list is in name order. A client draws
  the one made last on top, and those that don’t say when after them. With
  `group_chats.created`, `?created=1` (on the list and its stream) says when each chat was made
  (`createdAt`, milliseconds). An app from before refuses a list that
  says it, so the box says it only where it’s asked; to another computer, only where that one has
  `group_chats.created` too. The detail route still accepts
  any saved group chat link. Use the detail revision for actions.
  With `group_chats.newest`, `&newest=1` (on the detail and its events) begins at the last page, up to
  50 messages or 64 KB, where more than that came after `after`; `page.after` says where it begins.
  `&before=<n>` (on the detail) is the page that ends before message `n`, with only its own `results`.
  With `newest`, `results` has only the latest one and those `asks` is about.
  A chat’s computer from before answers both with the first page after `after`.
  Between computers, a `read` with `changes: true` is answered with `changed`: the detail `whole`
  first, then only what differs from the frame before (`delta`, as in `line.copy-deltas`).
  Every group chat takes messages, also at rest. `results` lists each result, oldest first, and
  `result` is the latest one. In `page`, a result is its leader's message (`kind` `result`): its
  `text` holds the conclusion, what happens now, what's still open and what's the person's call. `rest` says why nothing goes on.
  `asks` is what the chat asks the person, in the shape of a conversation’s asks: the questions its
  results leave to them (`question:<result>:<n>`), then who does what (`split:<result>`).
  `POST kuvo/group_chats/:id/answer` answers one, from any computer. A question’s answer is also a
  message of the person, with the question as `answers`. The host tells each once as a notice
  (`question` or `permission`, `data.requestSession` the chat’s ID, no `session`), which leaves
  every bell with the ask. In a member’s own conversation, the message that gives it a turn there
  carries `metadata.kuvo.groupTurn` (`groupChat`, `name`, `kind`), also said on the first row of a
  bot’s page that starts within that turn.
  With `group_chats.files`, `send` takes `files` (`[{uri, name?}]`, each a `file://` address on the
  serving computer or a `data:` one). That computer keeps a copy of each for every member to open. A
  message with one that can’t be read, or over 50 MB each or 100 MB together, is refused by name and
  not sent. A message’s `files` say each one’s name, size, kind and computer, with `path` and `uri`
  where the serving computer has it. A member that can’t open one says so in a `notice`.
  `waiting` says who the chat waits for
  before anything goes on, since when and why (`sending`, `offline`, `queued`, `noReply`, or
  `limit` with `until`). `line` says what the speaker does (“What a turn is doing”), from its own
  turn on the serving computer, else from the lists its computer tells anyway: at work, or
  `look: "you"` where it stands still for the person. Then `whyWords` is empty, and a client shows what that conversation
  asks (`kuvo/sessions/<id>/asks`) right there, answered on its own computer.
  With `group_chats.manage`, `GET kuvo/group_chats/:id/actions?host=` says what its menu offers beside
  its pin, in the shape of a session’s: `rename` and `delete`, with what’s asked first, and `held` while
  its computer is away or needs an update. `POST …/rename` takes `name`, and its leader’s plans don’t
  name it after that. `POST …/delete` stops it and deletes its messages and results. For a chat of another
  computer both go as a client command, only to one that has the feature and is there now, and the
  receipt is `pending` until that computer did it. The chat then leaves every list. Its members’
  computers are told (kind `forget`) to take it out of their conversations; one without the feature isn’t.
- **Group chats of before `group_chats.v2`** (`groups/<id>/`) become today's once, when the box starts:
  `grp_x` is `group_chat_grpx` from then on (`GroupChatId::of_earlier`). A computer that hasn't updated
  still runs its own, and is told that a bot here needs an update for a turn in one.
- **Group cards.** The incoming card of such a chat in a bot's conversation is an entry of
  `metadata.kuvo.news` with `{group, title, said}`. `group` is the chat's earlier id, also when
  that conversation is read from another computer. On older stored cards the box supplies it
  when the resumed turn or its posted answer identifies the group; otherwise it is absent, never guessed
  from a group name.
- **Posted answers.** A row whose words such a chat posted says so (`metadata.kuvo.posted`, `{group, title}`).

## Moves

A top-level chat without a project or a bot working in its own folder can move.
When both computers support `moves.projects`, a project session can travel with a private
copy of its folder. Places supplies `project` with the project name, other sessions,
commands to stop and any unanswered settings question. Start with `project:true`,
optional `with` session ids and the person's optional `env` answer. A project move
reports `trip`, `going`, `phase`, `keepOpen` and a title while the source needs to stay on.
The phases are checking, copying, step, sending, starting and done. During checking the
destination has yet to agree. No files or conversations have left, the sessions can run,
and the move has progress text without a title or percentage. A refusal on POST or a failed
receipt can name one selected session with `reason` set to `session` and `field` set to its id,
even if its side chat is the one that cannot go. With `env: true`, echo `project.env.files`
and `project.env.identity` in `envFiles` and `envIdentity`. If either is missing or changed
the refusal has `reason` set to `settings`. `POST kuvo/moves/:id/cancel`
stops a trip until starting, after which it answers 409. Local settings outside Git
require a separate yes. A done receipt can include stays with files
(up to 20 relative paths) and count for everything left at the source.
Other moves retain their existing contract.

Side chats and wake-ups go with it. A background command or subagent in any of the
conversations blocks the move. Sessions it started, unanswered asks, Vault items,
integrations and browser sign-ins stay on the source.

With `sandbox.work` on the nearest computer, add `from=<source key>` to
`GET kuvo/moves/places?kind=…&id=…` to list candidates for a sleeping source.
A bot or standalone chat offers a provisional `confirm`. A bot can offer
`companions` from the nearest computer’s copy of the session list. Only after
confirmation, wait for the source and check the selected destination against
its own answer. Ask again if the warning changes or, when taking sessions,
if `companions.revision` changes, even when the counts match. A live check
can find settings choices or reasons a session must stay. Where there is no
provisional question, in particular for a session in a project, selecting the
destination requires the source to inspect the files and offer project options.

Ask the source for `GET kuvo/moves/places`. For each destination show `places[].confirm`
when `ok` is true, or `why` and `note` when false. Both computers must be connected for
the transfer. If the destination is a rented computer on standby, the source wakes it
and waits for it to answer before starting the move.

For a bot, a place can also have `companions` when the source knows the sessions it started
there and the destination advertises `moves.tools`. Its `count` includes the `stayingCount`
that cannot go. Show `staying` rows by `title` and `why` (each has an `id`). A long list is
bounded, so show the remaining count too. The optional `settings` rows name an `id`, `title`
and all `files` the person may choose for that project session. Leave these unchecked.

To take the sessions, send `takeSessions` equal to that place’s `companions.revision` on
`POST kuvo/moves`. Omit it to move the bot alone. Optional `takeSettings` lists only session
ids whose named settings were explicitly selected. A changed selection gets 409 before any
move begins. Look again and let the person choose again. The tool accepts `take_sessions`
as a boolean and obtains the revision itself. Its optional `user_request` quotes the whole
current message and stays local. With an outstanding settings choice it still asks on a card.

After the request the client can go away. The boxes finish one move at a time by peer mail.
A batch uses one destination wake and checks the bot first. Each session has its own move
and receipt. The bot’s `progress` names the session in transit and its position among the
sessions that passed the initial check. A session that cannot go stays on the source.
The bot moves last with a summary in its conversation and in the originating receipt’s `note`.

1. `check`: the destination says whether it can run the item. Nothing is held yet.
2. The source holds the item, lets it settle (a minute at most) and packs it (1 GB at most).
3. `offer` and `ready` agree the bundle's `generation` and SHA-256 `hash`, which every later step
   names, so a stale offer never replaces the current bundle. `part`s of 30,000 bytes follow, 16 in
   flight, each acknowledged, until the destination answers `arrived` or `failed`.
   After a source restart, an identical offer gets `ready.received`, the contiguous count
   of parts from zero (absent means zero). Verification still covers the whole bundle.
   Damaged staging is packed again under a new generation.
4. The source checks again, and starts over if anything new arrived (three tries, then `409`).
5. `switch`: the destination records the ownership durably, starts the item up and answers
   `switched`, keeping one receipt per move id for good. The source retires its original.

Until the switch is asked for, a failure goes back to the original. After that, the source resumes
the original only on `dropped {neverSwitched: true}`. While an item moves, prompts and queue changes
get `409`, letters get `retry`, and wake-ups are held. The source names the new home for two days
(`moved`). What the move left on the source is removed a week after the item first runs at the
destination, and only on the destination's word. A client drops a moved conversation's row from the
source only once the item is listed where it lives now.

A bot's whole folder moves, its memory with it: `MEMORY.md` and `memory/` (one file per subject).
The box of the computer it lives on gives that memory to whichever agent runs it, up to 8 KB of
`MEMORY.md`; a client only shows and edits the files ([A bot's memory](../docs/architecture/bot-memory.md)).
With `bots.memory`, a client reads the page with `memory=apart` and the notes from
`kuvo/bots/:id/memory`: the list with the revision it has, then only the texts that changed. A save's
409 has both versions; a client asks which to keep and never saves over the other by itself.
With `bots.memory.remove`, `DELETE kuvo/bots/:id/memory` puts a note in its computer's trash and
`POST …/memory/restore` puts it back, by an ID the client chose when it removed it.
With `bots.job-base`, a job is saved the same way: `PATCH kuvo/bots/:id` takes `jobBase`, the job
`jobDetails` was written from, and its 409 has both versions and who changed it.
With `bots.material`, a bot's `look` may have a `material`, one of `looks.materials` in
`kuvo/bots/templates` (`flat` first; without the list, offer none). A look without one is flat colour, and so is a
word a client doesn't know: draw it flat and leave it as it is. A changed `look` that names no `material`
keeps the bot's; `flat` takes it away. A change to a bot on a computer without `bots.material` that names
another waits until that computer is updated.
With `bots.paint`, a color older boxes and clients don't know is told as one they do, `graphite`, with its
own name in `paint` beside it: a white bot's `look` is `color: "graphite", paint: "white"`. Draw `paint`
where `color` is `graphite` and you know the word; otherwise draw `color`. `looks.colors` in
`kuvo/bots/templates` has the names a person picks from, `black` and `white` among them. A changed `look` that says
`graphite` and no `paint` comes from a client that doesn't know the color, and keeps it; `paint: "graphite"`
says graphite itself was picked, and any other `color` takes the paint away. A change to a bot on a computer
without `bots.paint` that names one waits until that computer is updated.

With `bots.agent-look`, the owner accepts partial looks through `bot_change` and `bot_propose`.
Agents name a color in one word. Plans, changes, held edits and Undo use the same color and
paint form as the picker, including explicit paint for graphite.
A look alone can wait in a held edit. Its `look.agentBase` names the look the owner checks
before applying it. Send that edit only to a computer with `bots.agent-look`. A mixed request
or a new bot with a requested look needs a capable owner before anything changes.
With `work=short` the page carries only the work it shows, and the older sessions are read a page at
a time.

## Conversations

### The queue

Every box carries its sessions' queues itself, OpenCode's and the coding agents' alike, the same for
every client, and with no client connected.

- When a run ends well, the next waiting message goes 1.5 s later, unless the queue is paused. A
  Stop, a failed run, or a queue found idle after an engine restart pauses it. Only Resume, Send
  Now, Steer or a message of yours sent as `steer` unpauses it, also while the stopped run is still
  ending; a letter, a wake-up or a note doesn't. Steer into a run that goes on, its queue held
  without a Stop, sends that one message and leaves the rest held.
- An account checked on this computer can add `needs` to an entry of `kuvo/sessions/models` and
  to a held queue. It gives the `account` (id, name, shortName and optional label), `side` (agents or
  engine), `first` (install, signIn or key), `why` (never or ended) and `words` with a `{computer}`
  placeholder. Missing means there is no confirmed need. The existing refusal and action remain.
  A send or draft waits in the conversation with Edit and Remove. Signing into that slot releases
  all its waits in order, except those a person paused or a week old. A stopped turn resumes once.
  A sign-in start or addKey can name a session in `for` to change its plan on success. An unknown
  session returns 404. POST and GET `kuvo/free-model` take `for` in the body and query respectively.
  Supply a session ID to change it or `new` to get a model for creation. A `given` result has the
  model reference. Without a target the choice belongs to Chief as before.
- `kuvo/models/offered?signIns=1` adds `toSignIn` (needs and model names grouped by account),
  optionally `startsOn` (the model and its needs), and `nobody: true` only once all computers
  report no sign-in. Keep `signInsRevision` with the list per computer and picker scope. A
  subsequent request with `signIns=1&signInsRevision=<revision>` gets `signInsUnchanged: true`
  and the same revision in place of `toSignIn` if the list matches. Only reuse the cached list
  for this answer. Omit the revision when the list isn't cached. A changed list comes in full
  with its new revision. The existing `models` remains for models usable here. A free model must be
  chosen explicitly. POST `kuvo/bots` (201) and `kuvo/sessions` (200) can return `needs` beside
  the created conversation. With `waits: true` a person can start before choosing any model and
  send messages for the first account signed in here.
- `GET kuvo/accounts/catalog?used=1` may include `usedElsewhere`, up to six account IDs and
  their sides, most computers first. Empty means none, omitted means still unknown.
- `sign-in.waits` covers the account, queue, picker and creation fields above. A waiting bot
  says `needsYou`. Its first unattended arrival or interrupted turn gets one notice. The latest
  occurrence of a repeating wake replaces its previous text in place. Group attention can include
  `open: {session}` for that bot. A move offers `needs` beside the confirmation where its target
  can wait. Only a source that sees this feature on the destination adds `signInWaits: true` to
  its existing check. The destination checks its own account and may then accept with `needs`.
  The root and side chats keep their respective account slots. The receiving computer creates
  an empty slot if needed. An earlier version cannot opt in. A missing sign-in or a proposed
  account substitution from an earlier destination stops the move. A source checks the whole
  family before placing a hold and again before copying. A pending sign-in page must finish
  or be canceled here. A queue waiting for a model or sign-in requires this feature at the
  destination. Stop and Resume affect the manual pause, leaving that choice intact.
- **Stop names its turn** (`queue.stop.turn`): a client sends the `turn` it showed as running, the
  id the box gives with `running` and in `session.execution.started` (with `at`, when it began, in
  milliseconds). Once another has begun, that
  one goes on and only the queue is held. Without `turn`, whatever runs is stopped.
- **A restart isn't a Stop.** A run cut short by a restart ends `interrupted` with
  `reason: "restart"`, and neither holds nor pauses the queue.
- Order: `held` (in its order), then OpenCode's next step, then its queue, then what waits on the
  box. While the queue is paused, what the box sends on its own waits on the box.
- **Your message while a command runs** (a `user` message without a box note) moves what the agent
  waits on, a command or a foreground subagent, to the background after 3 s, so it reads you now.
  Other agents' letters, notes and wake-ups never do.
- **Edit in place** (`queue.edit`): a client changes a waiting message only through its `edit`
  route, naming the revision it opened (the outbox's for a draft still waiting at its box, else
  its conversation's). It never takes a message out to send it again. While the edit is open, the
  message is held on a short lease (not delivered at its turn's end or by the next step), which
  its open editor renews (`POST …/queue/:item/edit/renew`: `held` false once it isn't held). Saving
  puts the changed words in its place, and sends them straight away if the turn has ended;
  cancelling (`POST …/queue/:item/edit/cancel`, Esc) puts the original back as queued. A lease that
  lapses (the editor quit, crashed, slept or lost its connection), and a stored hold found when
  the box starts again, lets the original go on as Esc would. A `404` with `delivered` means the
  agent took it first, and the change goes as a new message. A box without `queue.edit` is edited
  as before: taken out, and sent again.
- A client of a `queue.edit` box draws a message for the agent's next step (`steer`, not `held`)
  in the conversation, wherever it waits, until the conversation has it. The queue over the
  composer is what waits for the run to end.
- **What's offered**: each message says where it's drawn (`shownIn`: `composer` or
  `conversation`) and `actions`, and the queue says `bar`, each for both of the conversation's
  states, `running` and `idle`. A client draws the state its conversation is in, as the box says
  whether it runs. A state is `{line?, go?, menu?}`: a line of words, the main action and the
  rest, each action `{id, title, tooltip?, stop?}`. Only Stop and Send Now carries `stop`.
  Clients that can echo the offer request `stops=1` on queue reads, events, reorder and delivery
  events. A follow on another computer passes the same option to the conversation's owner.
  Other clients get the reason and ordinary menu without a command action. Return the opaque
  offer unchanged as `?stop=` on that conversation's `now` request. It names this wait and the
  commands offered. Once the wait ends the message stays in order, even if another turn has
  started. Plain Send Now and retries stop no background
  commands. The `id` names the route, on the list the message came
  from (its conversation's `queue`, or this box's `delivery`): `steer`, `now` and `edit` on the
  message, `remove` its `DELETE`, `resume` the queue's. What sessions, wake-ups and others tell a bot
  waits as the rest does and isn't in its `items`, unless its delivery isn't confirmed. Held with
  nothing else in it, the queue says "Queue paused": as its `line`, or, where a usage limit has that,
  as `bar`'s, and a client draws it with nothing listed. A paused queue's `bar.idle` says
  "Queue paused" (unless the queue's `line` says why) and offers Resume. A refusal's words are its
  `message`. Where the agent takes nothing partway through its turn, `bar.running.menu`
  offers `queue`: a client queues whatever is sent meanwhile, and offers no Steer on one on its way
  there. One steered all the same is read once the run ends. On a box without these fields, offer Steer while the run goes on,
  Send Now on one for the next step or on the box, Send with none, and Resume over a paused queue
  while nothing runs.
- **Given to the turn under way**: a message the agent has, or is being given, waits in the
  conversation (`shownIn`) until the agent reads it, and its `actions` offer nothing: no `go`, an
  empty `menu`. Its row comes where the agent read it, so what the agent was still writing stays above it.
  A box from before this puts the row in as it gives the message.
- **Waiting for a model**: what's sent to a bot that has none yet (Chief, before anyone has signed in to
  an agent) waits in its queue, also over a restart, and goes in order once it has one. It's drawn in the
  conversation (`shownIn`) as sent, `deliveryLine` says what it waits for where something is on its way,
  and its `actions` have no `go`: it can only be changed or taken back.
- **Before the box can answer**, a client draws what `kuvo/info` said when it was last read, and
  asks nothing more: `sendingOffer` (`{actions, shownIn}`, as a listed message's) on a message of
  yours on its way, until a list has it and its row's own take their place; and `answerFailed`,
  said before why, for an answer to an ask that didn't go. Every action goes by the message's id,
  so the box settles one that arrived or went meanwhile. A save refused because the message went,
  was taken back or was changed meanwhile says `note`: what to say beside the change still held.
  A box before these says none: a client offers as above, and says it in its own words.

### Undo a coding-agent message

Check the owning computer's `kuvo/info.features` for `agents.undo.status` before using this
contract. Ask
`GET kuvo/agents/api/session/<id>/revert/status/<messageID>` before confirming Undo.
Its `data` contains `canRestoreFiles` and `canRestoreConversation` (booleans), and
`warning` when there is something to explain. When files can be restored, `paths` lists
the affected repository-relative paths for confirmation: those the agent changed last. Files that
someone else changed last, or may have, stay as they are: `left` lists them, and `warning` names
them in words. A box from before this puts them back too, and says no `left`. If the files are no longer kept, it says:
"Files from before this message are no longer kept (Undo keeps 7 days). You can still take the conversation back to here; your files stay as they are now."

`POST kuvo/agents/api/session/<id>/revert/stage` with `{messageID}` rechecks these facts;
its `data` contains the availability flags and warning (if any), plus `messageID` and `files` (file changes).
A successful stage restores the available files, and the session's `revert.messageID`
marks the inclusive conversation cutoff. The original rows remain saved for Redo.
The next accepted prompt commits the cutoff and resumes the native conversation at
the cut when the agent supports it; otherwise it starts from the surviving transcript.
`DELETE kuvo/agents/api/session/<id>/revert` clears the stage
and restores the saved files if any were changed; it refuses if those Redo files
are no longer kept. A file that changed since the Undo stays as it is: the answer's `data` has
`left` and `warning` for those, as above. (A box from before this overwrites it, and has no `data`.) Send all three requests to the owning computer, using its
ordinary authenticated connection (including through the relay).

What the agent changed about itself in the messages that go is taken back with them, and Redo puts it
back: a bot's job, name, personality and model, a setting or skill (whatever offers `undo`, below), its
memory, and what it did to its wake-ups and watches: those it set go, those it canceled are back, and a
note it added to the one that waits for the person is out again. What someone else changed or canceled
since stays as it is, and `warning` names it (`left` is only files). One that comes back goes on at its
next time. A wake-up for one time that has passed meanwhile isn't sent late: it stays canceled, and
`warning` says so in a sentence of its own. A box from before this leaves all of it as it is.

For computers advertising `agents.edit-resend`, each user entry returned by the
conversation transcript has a boolean `canEdit`, recalculated on each read from
the retained snapshots (also present in delivered user message events). A saved
conversation page returned with `away` always has `canEdit: false`. The client sends
`POST kuvo/agents/api/session/<id>/edit-resend` to the owning computer with
`{messageID, id, text, files?, pasted?}` (the original message ID and a new prompt ID,
using the ordinary prompt's text and attachment format). With no `files` (or an
empty list) and no `metadata`, `text` is only the new words: the owner keeps the
rest of the original (its files, its blocks after the words and its parts; a
pasted part stays marked where its words still are unless the client gives
the complete new `pasted` list, by UTF-8 byte offsets in `text`; newly named
`@` agents are resolved as in a send and agents no longer named go; who a
letter was from and a wake-up's card don't stay). Kept files retain their
stored MIME type. Empty words are allowed with remaining files or blocks;
a wholly empty replacement is refused.
The receipt is the request as sent. The owner validates
the snapshot, stops any running turn, restores the affected files, and cuts
the original message and everything following it, including waiting messages.
The accepted reply is `{data:{id}}`: the replacement is durably in the delivery
line and resumes the native conversation at the cut when possible, otherwise starting
from the retained transcript. Where files stayed as they were, `data` also has `left` and
`warning`, as Undo's answer does (and again to a retry). What the agent changed about itself goes too, as with Undo.
No staged revert is shown. Before acceptance, an interrupted edit rolls back
the cut and file restoration; an already-stopped turn remains stopped. After
acceptance ordinary prompt delivery and agent failures follow the usual rules. Retry with the same replacement ID
and payload after a lost response. An expired or missing snapshot is refused,
not turned into a conversation-only cut.

### A conversation's asks

Every ask says the same things in `shown`, and a card of any kind is drawn from it: `title` (the
ask), `line` under it, who asks (`from: {name, provider?, bot?}`: a bot, or the coding agent), `about`
(`command`, `files`, `folder`, `permission`, `macPermission`, `page`, `question`, `vault`, `integration`,
`reset`, `delete`, a proposal's kind or `other`, with a plain icon for an unknown one),
`waits` (work stands still until it's answered: a step, or an agent that went on and has ended its
turn; never an offer), `at` (since when), `note` (what an answer does),
`until` (when it ends by itself) and, where it has no `choices`, its buttons' words, `yes` and `no`.
`why` is the agent's own reason, which `line` quotes as the agent's words; without one the line says only
who asks, never a reason of Kuvo's. What's special to a kind (a command, fields, choices) stays in that
kind's own fields. `asks` come sorted: those that can be answered, what something waits for, then the
oldest. A box before `shown` sends none: draw the same from the kind's own fields, whose `title` and
`message` stay for clients from before it.
What a session asks that another conversation started (a bot or a session, with `asks`
in its `wake`) is its starter's first: until the starter answers it, only the session's own card shows
it, its row has `askForBot`, and nothing counts or tells of it. It becomes the person's, everywhere at
once and with one notice, when the starter gives it to them (`answer_ask`, `decision: "user"`, or an
allow only the person may give), when two turns have read and left it open, or when the starter
can't act (gone, archived, its queue held, blocked on a question or its computer away). After
the first turn the starter gets the whole ask once more. No clock decides it. The box notes
the handoff in `run/work/work.db` (`told`, `askHandedOn`). Then a session's asks also have what the sessions it started on
the same computer ask the person: `shown.in: {session, title}` is where one is asked, and its answer goes
to the conversation it's shown in, as any other's. What Kuvo asks itself (the Vault, a page's code, a
sign-in) is the person's from the start. An offer nobody waits for stays with its own session.
A code or a step a page needs (`browser_ask_code`, `browser_ask_user`) is asked here too: the code as a
`browser` card with one field, `code`, and `until`; the step as a permission, `once` for done and `reject`
for not now.

The box words every card. A client never makes the first answer of the box's own asks the default.
A card says the answers its keys give: `keys: {return?, escape?}`, each a choice's `answer`
(none where a key gives none, as Return on the box's own asks). Where more than one ask waits, each
says where it is (`of`, "2 of 3"), and so does each of a question's several questions. On a box without
these fields, Return answers a permission with its first choice and Escape picks
`instead`, else `reject`. In the app Escape only puts the card away, folded to a line on the
message box: it gives no answer.

An agent can list its own open requests with `my_asks` and take one back with `id` and `why`.
Only a verified call from the asking session can do this. The ID names that request, including
the revision of a proposal. Taking it back competes with the first claim of an answer. It gives
no answer or permission. The card leaves the existing asks stream and the bell, and the conversation
keeps one `system` line. A native permission check that only accepts a decision stays
with the person. The Vault-only `vault_withdraw` still accepts its original ID.

`unreadable` (also on `kuvo/vault/asks`) says why some asks couldn't be read: `asks` still has the
rest, but isn't all there is, so an empty one never means nothing waits.
A Vault request or a permission with `posted: true` (a project, a limit reset) leaves the agent
working like a posted question. A request for an item is posted at once. One to use an item becomes it
after a minute without an answer: the call returns without having used anything, the card stays, and
the answer is told to the conversation, for the identical call to use once. The message box stays usable beside every ask; only what isn't
`posted` is drawn as waiting for the person.
A posted permission with `shown.about` set to `macPermission` asks for one switch on the Mac
named in its title. Draw `message` when present. Keep the card until it leaves the asks stream.
The offered `once` opens System Settings on that Mac, or shows Kuvo Helper in Finder when
`item` is `finder`. Neither grants access. Only the Helper can report Allowed. The offered
`reject` means Not Now. Each waiting conversation gets its own answer in
`metadata.kuvo.proposal` with kind `macPermission` or `macPermissionLater`. Older clients can
show and answer the same permission choices. A computer from before this tool never offers it.

A permission with `folder: {label, path}` takes a folder with its answer: show a field filled in with
`path` and send it as `folder`. Without one the box uses `path`. A 400 leaves the card open.
An `other` card with `proposal` (`sessions.asks.proposals`) is something an agent proposes (a skill, a
setting, a bot, a conversation to move, a report to the Kuvo team) for the person to approve: nothing is done until they say yes. It's an offer: no work depends
on it, so it isn't in `needsYou`, its notice has `quiet`, and after three days without an answer it ends
by itself. The conversation then keeps the card in a `synthetic` row, as below, and its agent isn't woken. With `edit`, show its texts to read first, and as fields once that's pressed. Draw `changes` in order, each by its `style`, and `note` and `warning` where given.
(`reason` is the agent's why, for a client that shows the card away from the conversation, where the
agent has said it itself.) Answer `{answer:"once", version, edited?}` with the `version` the card said
and the texts the person changed, by `key`; `{answer:"reject", version}` is not now. A 409 says in
words what stopped it and the card stays: what it's about changed (the card says how it is now), or
`field` names the text to put right. Without `accept` only not now is offered. The answer's message in
the conversation carries the answered card as `metadata.kuvo.proposal` (`{id, kind, title, line?,
changes, words, open?, again?}`): draw it where that message is. `again` offers to open it again with
`{answer:"again"}`. While it `holds` there's no yes: say why (`holds`), and only not now is offered; the
agent is reading what the person wrote, and may propose it again as the same card. With `goes`,
`accept` opens that place in the app and answers nothing: `service:<id>`, a service's page in
Marketplace; `sign-in:<computer>:<id>`, the same at that computer's sign-in; `add-service:<address>`,
what Marketplace says of an address. The person signs in or gives a key there, and the card ends by
itself once it works. A client that doesn't know `goes` answers, and gets a 409 that says so. A change may have
`fact`, one line `now` says whole, with what it's about for an icon (`time`, `model:<provider>`,
`computer`, `project`, `personality`; a plain one for any other); `more`, shown once the person asks
for details; `changed`, different from what the card said before: mark it until they've seen it; and
`first`, how many of its lines to show, with all of them a press away. A bot's changed job also has
`marked`, all of it line by line: `{kind, text}` with `same`, `added` or `removed`, or `{kind: "changed",
runs: [{t, text}]}` with `t` a space, `+` or `-`. A `bot` proposal has the bot's
`look` (`{color, shape, face, material?, paint?}`, as everywhere a bot has one). For a new one, `when` says when it works and each `wake:<n>` has in
`now` what it's told then: show them all before Create. The bot it made (`open`: `bot:<id>`) says in
`kuvo/bots` how its first work goes (`first: {state, words, result?}`, `state` being `working`, `done` or
`stopped`): show that on the answered card in place of `words`. Create may be pressed again after a lost answer: it's the same bot, as it was accepted the
first time, so nothing on that card is `editable`.
Several things proposed together have `rows` (`{id, title, look?, words?, small?, picked?, made?, failed?,
open?, changes?}`): draw those and not `changes`, which say the same to read for a client from before them.
A row with `picked` can be left out, and `accepts` has the yes's words for one of them, for two and so on.
Opened, a row shows its own `changes`. Answer with the ids left in as `picked` (all of them without it) and a
row's changed text as `<id>/<key>`. When only some could be made, the card stays: those are `made`, with
`open`, the others say why (`failed`), and the yes tries only them. The kept record has `rows` too. A client that doesn't know `proposal` shows the card's title and message, and
dismissing it means not now.
A project, a limit reset, a Vault request answered after its agent went on and a question that was
skipped leave the same record, with no `changes`: draw one as a line with its title and `words`. `open`
is what it made, `skill:<name>` or `project:<folder>` on the conversation's computer; offer Open only
for one the client knows.

**Your answer** to a posted question is a message of the person's own. It carries
`metadata.kuvo.yourAnswer: {title, words, change?}`: draw `words` as theirs, under `title` (its `news`,
for clients from before it, says the same as a card). `change` is the question again with what was
`picked`: another answer to it goes to `kuvo/sessions/:id/asks/<the message's id>` with `{answers}`, comes
as a new message and wakes the agent, and the old one stays without `change`. A 404 or 409 says why it
can't be changed. The message that asked carries `metadata.kuvo.asked: [{line, answer}]`: a line that
shows the message `answer`.

For a verified request to create a bot or replace a job, a live owner with `bots.requested`
accepts a `bots` call with `do: "requested"`, a request UUID and an action. Only `make` and `job`
carry `input`. The conversation's computer vouches for the user's words and the check for outside
steps. A repeated `result` asks what happened by request id. The owner checks a creation before
Undo (`check`, then `remove` if safe) and restores a job from its own receipt (`undo` or `redo`).
The asking computer shows the usual line only after confirmation. An older owner keeps the card.

What an agent may do at once (changing or pausing a bot: `bots.by-agents`) asks nothing. Its step
carries `changed`, one `{id, kind, title, line?, look?, changes, words, open?, undo, at}` for each thing it
changed: draw each as a line with its title and `words`, and its `changes` under it. One with `marked` is
one line, `words` and `line` (what changed, briefly), that opens the job with what changed marked, while the bot's
`jobDetails` are still what it left. The conversation's
asks say in `undos` (`{id, past?}`) which can still be taken back, for a month: only those offer `undo`,
`{answer:"undo"}` on that `id` by the same route. With `past`, something changed it since: say that in place
of `words`, without the button. A 409 says why it can't be undone and a 404 that it's undone or gone.
Once undone, the conversation carries an answered card with the same `id` and `undone`: its `words` then
stand where the change was said, and it isn't drawn a second time.
One with `show` was only offered (a bot an agent suggests): nothing was done. `show` offers
`{answer:"show"}`, which puts it on a card, and `undo` is the no. After a no its entry in `undos` has
`past` and `undo` together. Send `{answer:"restore"}` to undo that refusal. Repeating either action
leaves the decision unchanged. Hide an offer without a current entry in `undos`, including when
suggestions are switched off.
If `suggestedItem` names a current choice ID, show its choices with `suggestedTitle` first.
Picking an item only reveals its choices. Consent always requires an explicit answer.
A Vault card can offer inline entry alongside existing choices. Draw `addApiKey` for API keys
or `addItem.form` for the kind in `addItem.kind`. For a sign-in, use the displayed site or ask
for it when supplied a `siteLabel`. Never infer a choice from the name, site or row position.
With `vault.request-key`, first post
`{answer:"reserveKey", session, ticket}` to the owner's `kuvo/vault/asks/:id` with a fresh ticket.
Only on success send the value to this computer's `POST kuvo/vault/items` with `inlineKey:true`,
`who:[]` and the offered `onlyHere`. Never put the value in a draft or answer. Return only the
saved item id, changed stamp and revision with `answer:"allowKey"` and the ticket to the owner.
425 means retry this receipt while the copy arrives. Release with `answer:"releaseKey"` and
the ticket on a definite refusal or after giving up on the receipt. Never replay the add.

For `vault_ask_to_save`, a Vault card carries `saveItem` instead: the same fields, and no item to
give. Require local `vault.request-save`. Use the reservation and receipt above with `reserveSave`
(and the `name` entered) and `saved`; never `reserveKey` or `allowKey`. The owner checks the exact
copy and that nobody may use it, and tells the agent the name. A `saveConflict` on the card, or with a
409 to the reservation, says the name is taken: `copy` is the free name for Keep Both, and `replace`,
where it's there, is the version Replace takes the place of, sent as `replaceSaved` with both the
reservation and the local add. A version changed meanwhile is refused. Release the reservation
whenever the add fails, so it can be tried again; without an answer to `saved`, leave it to run out. The same
`saved` can be sent again: it's 200 where it was taken before, and 404 once the reservation ran out.

An integration's `kind: "elicitation"` carries its `server` and `message`. For `mode: "form"`,
show `fields` by `key`, using each title, description, required flag and optional default. Mask
only `format: "password"`. Send `{answer:"accept", answers:{…}}` with JSON strings, numbers,
integers, booleans and enum option values (not labels). Include every required key even when
its value is false. Omit unused optional keys. The owner checks types, choices, lengths and
bounds against the pending request, including on the older form reply route. A 400 leaves it
open. Never log values or keep drafts. A form with a password goes directly to the waiting
agent. Its answer has no replay file and can be requested again after a restart.
For `mode: "url"`, show the HTTPS destination and open it only on request. Send
`{answer:"accept"}` without fields when opened. Either mode takes `{answer:"decline"}` or
`{answer:"cancel"}` (also `{dismiss:true}`). Unsupported forms stay `other`, dismissal only.

Permission and form replies go over a live connection to the current owner, never queued in peer
mail. The box where the work runs enforces Full Access confirmation, starts from other computers,
Permissions and vault consent. OS access and vault unlock are granted per computer,
never by a pairing or a setup save. A saved value is answered only to the app on its own computer
(`kuvo/vault/items/:id/values` refuses the relay and SSH): a secret field whose `shows` says
`local: true` is read from the box on the client's own computer, never the page's. A browsing ask listed by two boxes has one id: the first answer
counts.

### Words are the box's

Every word a client shows comes from the box, drawn unchanged: a step's `title` and `doing` and its
failure `line`; a computer's `title`, `detail` and `notice`; account and service titles; a model's
`refusal` and `action`; approval options' `title` and `detail`; update lines; a summary's `title` and `workingTitle`. A client acts on the
values (`reach`, `working`, `state`), never on the words. A write that sends `was` gets `409` if
the session changed since it was read.

A bot's row (`kuvo/bots`) is drawn as sent, one on another computer too. `line.waiting` is the part
of `line.words` drawn as waiting on you; with `line.waking`, a client that can't hear the box shows
`line.kept` (none: the job). `mark.kind` is open: none is drawn for one a client doesn't know. A
refused change with `reason: "explained"` says all there is to say in its `message`: shown alone.

A conversation's page says what a client would otherwise word or count. A turn's end
(`idle`) has `line` and `tone` (`danger`, `quiet`), both `null` where it shows nothing; a step
that stopped with an error has `metadata.kuvo.stopped: {title, line}`. A page's tool steps and
thinking are grouped in `metadata.kuvo.stepGroups` on each row a group reaches: `{key, parts, line?,
done?}`, `parts` being which of the row's `content` are in it. A group with `line` folds to it
(`done` counts the finished steps, for while one is under way); a failed step still shows. A row
read alone carries no groups. A group a page cuts has the same `key` on every page it reaches and
is counted whole, so a client joins pages by `key`; its newest row's marks are the latest. A step
heard live says the same as `data.stepGroups` (its row's groups) on `session.reasoning.started`,
`session.tool.input.started`, `session.tool.called`, `session.tool.success` and
`session.tool.failed` in `kuvo/agents/api/event`; an event without it takes its group from the next
read. A group that may hold steps the box didn't read says `partial`: its key and count are only
what was read (one too long to follow, and every cut group from an older box).
`kuvo/sessions/:session/open` says `workingTitle` for a running turn's row. (`activity` says more: “What a turn is doing”.) A client draws these;
where a box sends none (an older one) or says `partial`, the steps between two blocks of agent
words form one group, and a group of two or more tool steps folds to a counted line.

### Following a single conversation

On `kuvo/agents/api/event` and `api/event`, `session=<id>` selects the conversation plus
the feed's connection and model notifications. `models=1` selects just those notifications.
The unqualified routes still speak for every conversation. A peer follows
`kuvo/peer-session/:computer/:session/events` as before.

A reader can add `changes=append` to its single-conversation subscription. Only a supporting
owner sends the following forms. A beta 104 owner ignores the request and a beta 104 reader
never asks. A reader accepts ordinary events alongside these forms, including an ordinary
tool event when the owner couldn't read its labels in time.

- The append transcript can omit `session.background.updated`. Activity follows the command
  list on `kuvo/work/background/:session/events`. The running turn's line still arrives as
  `session.activity.updated`. Subscriptions without the opt-in keep the background notices.
- A text or reasoning end can give `textCheck` in place of the block's words. A step end
  with `marked: true` finishes the displayed step in place.
- A call or result can give `tool`, the page's labeled tool part. The call replaces the
  input-end event and carries the input once. `inputCheck` reuses an input already received,
  parsing streamed JSON first. A result carries its content once. Each index in `outputParts`
  takes its text from the reconstructed `state.metadata.output`.
- A progress update or tool part can give `output: {at, check, delta}` outside its metadata.
  Append `delta` to the first `at` UTF-8 bytes of the previous output after checking that prefix.
  An empty delta confirms the output. With `result: true` these words belong to the single
  text part of the result instead. A replacement that doesn't extend the prefix goes in full.

Each check is the base64url encoding without padding of SHA-256 over the value's canonical
JSON, including quotes for a string. A missing part or failed check asks for the current page,
keeping the displayed content until it arrives. An ordinary whole turn still ends with a page
read for the final outcome and marks. Nothing about how a page is stored or verified changes.

A reader that can load one command separately adds `outputs=folded` to its open, message
pages and single-conversation `changes=append` subscription. The nearest computer passes the
option through. A folded shell step keeps its command, label and outcome. Its
`state.metadata.outputDeferred: true` takes the place of printed words, including text in
the final result. Further output alone leaves that row unchanged. Older owners ignore the
option. Readers ask separately only for steps that actually have the marker.

While the step is expanded the reader watches
`kuvo/agents/api/event?session=<session>&step=<message>&call=<tool>` on the owner.
The owner checks the same visibility as a page and sends `output` events at most once per
250 ms. Each event carries either `data.text` for a first or replacement tail, or
`data.{from,at,check,delta}`. Keep the UTF-8 bytes from `from` inclusive to `at` exclusive
of the previous tail, check that string as above, then append `delta`. If the check fails,
discard the change. Reopening starts with a complete tail. `done: true` marks the last
update. `output.unavailable` means the step could not be read. Closing the step, hiding
the conversation or receiving the last answer releases the subscription.

A message page reads at most 500 rows per batch. A folded page allows 100 × 4 KiB of
row JSON, a legacy page 100 × (30,000 + 4,096) bytes. A single row always fits on its
own. A jump has a budget for each direction. Follow the returned cursor even for a short
page.

In a bot's own chat the box decides once what each turn is, for its pages, its notices, its
list and its state, and a client draws what it's sent. What the person asked for shows. Of a turn
they didn't start, only what is for them is on a page: words the bot marked for them, a question, a
card with what it says of it, a picture or a file, a changed job, a failure with its reason, and the
last message where they wait for it (a wake-up set for them, an answer that comes late, work it
started). The rest isn't sent: a row with nothing for them is left out, and a part of one that isn't
for them is blank, so the others keep their places. A page reads on until it's full, and `cursor`
goes by the rows read: `more: true` beside its `next` says there's more before a page that isn't
full. A client goes back from a full page, or where it says so (OpenCode has a `next` on every page). Live, such a turn's own message events aren't sent; `session.message.updated`
says there's something to read, and `session.execution.*` and the working line go on as in any turn.
A bot begins what is for the person with `[for you]` (`[note]`, from before, is for quiet work); the
box takes the marks off every page, event and list, half written too, so a client never sees one.
An older box sends every turn whole.

A successful `start_session` tool step carries optional `startedSession: {session, title, computer:
{id, name}}`, naming the session it made and the computer it was started on (id is its computer
key, or `here` on an unpaired computer). This is kept on the step, including remote starts and
receipt replays. For completed steps without a saved identity the box supplies it when recoverable;
the client never reads it from the reply wording.
A successful `answer_ask` step similarly carries optional `answeredSession: {session, title, computer: {id, name}}`,
resolved on the computer that answered the ask (even when the tool was given a name), and kept on
the calling step across completion and receipt replays. Where the native step arrives late, the box
recovers the saved identity from the exact successful call rather than looking up its current title.
Where the answer was given as JSON (to several questions, or several choices), `answeredSession.answer:
{line, words}` says it in words: in one line, and whole in Markdown, each question with its answer in the
questions' order. Without it a client shows the call's own `answer` as it was written.

A Kuvo `send_message` call has a `sendResult: {outcome, target, words}` on its tool step in
conversation pages (a `session.message.updated` event tells clients to read that row again) and,
for a completed call, on the `POST kuvo/agent-tools` answer. The same field may accompany a
`503 retryToolCall` response; a same-ID retry can replace the attempt’s result. `outcome` is
`refused` (not sent), `sent` (accepted or uncertain, with words that say when delivery could
not be confirmed, and then `unconfirmed: true`: clients say those words under the message), or
`failed` (a terminal delivery failure, not just a lost confirmation).
`target` is the recipient, including the input's target when a call is refused; `words` are
box-authored presentation words, such as “It had no text.” or “It wasn't delivered.”
The tool response's `text` and `isError` remain for the agent, not the card. The box also puts
the same `sendResult` in `metadata.kuvo` of a later outbox-failure note to the sending
conversation. Clients show delivery failure only for `failed`, never for `refused`, and never
read raw tool output or schema to interpret either result. Older boxes may omit the field; a
box that sends it advertises `agents.send-result`, so a client can tell a step heard failing
that will get its result from one on an older box.
A completed `send_message` step from a release when it could wait for an answer carries
`sendReply: {from, text}`, who answered and what they wrote. A completed `schedule_wake_up` step
carries `wakeAt`, when the wake-up is due in milliseconds since the epoch. Clients never read
either from the step's text; from older boxes they show no answer and no time.
A step the person was asked about carries `youAnswered`, what they answered in words ("You allowed it
once"): show it on the step. Without it nobody was asked, or an older computer didn't keep it.
One they didn't allow never ran: it carries `notDone` ("Didn’t run", "Didn’t make a project") in
place of what it did, followed by its command or file where the client words the step itself, and
none of what its agent wrote for a result. Clients draw it as neither run nor failed, with nothing
to open. The group's counted line says it as "1 step not allowed".
Completed `cancel_wake_up` and `queue_add` steps optionally carry `cancelSummary` (the
wake-up's summary) and `queueNumber` (the new item's number). Missing fields mean no summary
or number is known; clients never extract them from reply text.
Kuvo tool lookups carry `state.toolLookup` on the conversation page, including requests
through `call_tool`. Show `doing` or `title` alone. The optional `query` gives the full text
when shortened, and `answer` gives a readable reply such as a list or a miss. An empty object
adds no details. Failures still carry their usual explanation.
A failed step of one of Kuvo's integration tools carries `integration`, the integration's id. It
doesn't say why the call failed: whether a sign-in is missing is the row of the conversation's
computer in `GET kuvo/marketplace/apps/:id?computer=` (`signIns`), never the step's error text.

### An agent's to-do list

An agent's own to-do tool (Claude Code's `TodoWrite`, Codex's `update_plan`, OpenCode's
`todowrite`) is an ordinary step of its conversation, and Kuvo says nothing of the list to the
agent. Some older boxes also send `plan` on a page, `plan` and `planLine` on a
list row and `session.plan.updated` events, and serves `POST …/plan/dismiss` (`agents.plan`): a
client ignores them all.

### A computer that isn't answering

A page showing another computer's data keeps the last it read, never dimmed, and asks its own box
for the one line to say while that computer isn't answering (`GET kuvo/computers/stale`,
`computers.stale`): the box knows whether it's away, and words offline, updating, failed and the
empty state, with the time on the client's clock. The client says what it saw (`seen`) and when
its data is from (`since`); it runs the timers (updating after about 1.5 s, quiet tries again).
While a line's `writes` is false, every control that changes that computer is off (reading,
copying, opening and the client's own stay on); otherwise they stay on, and an edit on old data is
refused by the row's revision with the page as it is now (from another computer's app, its
`message` says where it was updated from). A box without the route: the client keeps its older
words.

The computer's own page says it in the line's `away`, where the box gives it: `line` under its name
("Not answering since 14:05. This is how it was then.") and `check`, one card with what to look at
and its button. Without `check` nothing is wrong there (it's asleep).

For a named sandbox, a Settings line in state `standby` allows editing the last copy.
State `wake` means the tab was never read: opening it wakes nothing. `retry` is then the word on the
one button that does. Use `POST kuvo/computers/:key/connect`
for that button or a pending edit. Show `retrying` while waiting for that computer to connect,
then submit the edit once with its original revision. On failure keep the input and ask for
the line with `tried=1` to show `retry`. The general offline list still omits standby.
Its `words` say how it stands (asleep, waking, couldn't be woken), for one line under its name,
and `detail` stands where a tab that was never read would be. A sandbox that's being reached again,
also as it switches versions, has the state `connecting`: its changes wait, with nothing to press.

### Session lists

- A session's `kind` is the first of these that matches: `subagent` (it has a parent), `seat`,
  `hidden`, `bot`, `chat`, else `project` where a listed project holds its folder (by its worktree,
  then its folder, then `kuvo.filed`), else `chat`: a folder no project holds is never a project of
  its own, and starting a session never makes one. A client shows no kind it doesn't know.
- `since=<at>` resumes a list. A cursor the box can't resume from gets `full: true`. `pending`
  names places not read yet, and their sessions are never reported gone.
- A client draws project sessions under their project, chats under Chats, and subagents under their
  parent. It never sorts, slices or counts a project's list, `chats` or `pinned` itself (`shown`,
  `total`, `more`): "Show more" asks `kuvo/sessions/page` with the list's `more.cursor` and its
  project, or `chats` or `pinned`. An opened one is asked for again when the list's own line changes
  (`updated`: its newest session's time, as order past the first few may have changed).
  Vectors: `vectors/session-lists.json`.
- `archivedGroups` are the archived sessions, newest first in each: one group for a project (its
  `directory`), and one for all of a computer's chats, whose `directory` is empty (a box from
  before December 2026 sends one for each chat's folder).
- A client calls a session its `displayTitle` and a project its `displayName`, never words of its
  own. `title` and `name` are what someone gave them, none until then: what a rename starts from,
  and never sent back from the display words. Both, `chats` and `pinned` are optional: an older box
  says none of them, and a newer box says them for an older computer's rows.
- A session marked `kuvo.branchedFrom`, `kuvo.startedBy` or, on one from before handoffs went,
  `kuvo.handoffFrom` shows under that conversation when both are in the same list, newest first. A subagent is never grouped this way.
- **Side chats.** A side chat is a session of its own, started with `POST kuvo/sessions {side}` on
  the box of the conversation it's beside: in that conversation's folder, on its model unless
  another is named (`kuvo/models/offered?side=` offers it so), marked `kuvo.sideOf`, `hidden` in
  the lists, and listed only by `kuvo/sessions/:id/sides`. It runs as any session (tools, pictures,
  asks, Stop); its own instructions name the conversation, which it reads as it is now with
  `read_conversation`. It never writes into it (`send_message` to it is refused) and goes when it's
  deleted. It moves only with that conversation, in the same move (`moves.side-chats` on the other
  computer; one without it is refused while there are side chats), and isn't started while it moves.
  A client shows its tabs beside that conversation, never in a sidebar list, each named by its
  `title`: closing one archives it, and the tabs of those not archived come back as the
  conversation opens (on its new computer too, after a move). Its asks and notices open that
  conversation with its tab.
  Compatibility: the side questions before them (`btw.*`, kept in `agents/side-questions.json`)
  are gone. They were one-off answers with no session to carry on in, so a box with side chats
  neither reads nor shows them; the file stays for a box from before, which still answers them.
  A client with a conversation open follows `kuvo.carriedTo` when it's archived: the new
  conversation takes its place, draft and all.
- **Read state is the box's.** A session is unread while `time.idle` is later than
  `time.viewed`. Clients use `POST kuvo/sessions/<id>/read` (returns `{"read":bool}`) to mark
  the latest turn read. A session another conversation started is that conversation's: it's
  unread only for what it asks the user and for a reply to a message the user wrote in it
  (`time.replied` later than `time.viewed`), and opening it changes nothing else. The older
  engine's `POST …/view {idle}` keeps the later value. A read tells every client
  `session.viewed`. `POST kuvo/sessions/read` marks one computer's sessions,
  subagents, bots and group chats read, returning `{"read":number}`; asks still wait.
  With `sessions.read.project`, `?project=<local directory key>` scopes the read to a single
  project, including its bots and descendants. Group chats aren't filed under projects; they
  are included only with no scope. Call the route on each relevant computer for the whole setup.
  Never send the project scope to a computer without that capability: it would mark everything read.
  With `sandbox.read-marks` on the nearest computer, use either read route there
  with `?computer=<sleeping owner key>` and optionally `&project=<owner directory>`
  on the bulk route. Only unread conversation turns already listed here count.
  This has no effect on group chat or bot seen actions. The local copy changes
  immediately. Only matching unread turn end times are sent when the owner
  advertises the feature and reconnects. A later reply stays unread. Never send
  the computer selector to an older computer or wake for a read mark.
  Without `sessions.read`, use the computer's own `GET kuvo/sessions/list` and
  `POST kuvo/sessions/<id>/read` (`sessions.actions`) for unread conversations, plus its
  bot and group seen routes if supported. The individual route reads up to the latest turn
  at the time of each request; it doesn't accept the earlier list's idle timestamp.
  The older bot seen route also reads its own conversation, so skip it for archived or
  moving conversations. On older Rust computers a listed OpenCode conversation
  may not have been imported yet: if its individual read returns 404, read its transcript
  (`GET kuvo/agents/api/session/<id>/message?limit=1&order=desc`) there, then retry the read.
  A successful individual read confirms the latest turn as read, even if such an older
  computer's list still shows its previous unread turn. Draw that confirmation only for
  the exact turn and owner asked, until the list changes.
  With `sessions.unread`, each local or merged list carries the whole `unreadSessions` array,
  even on delta lines. Each entry names `session`, its list `root` (itself or its top-level
  parent), `project` (the root's project key, absent for Chats), and `unread` (turn end ms).
  The box orders the reachable unread conversations newest first and excludes archived,
  moving, and away rows, hidden runs, group seats, and children without a reachable
  same-computer Sessions root. Use these for
  the sidebar's marks; a folded project or Show more bears a mark where its
  targets are hidden. The first entry can be opened directly when none is shown.
  Mark All uses the same unread-turn eligibility on each owner, and also reads the
  separate Bots and group chat marks; it reports an incomplete read rather than success.
- **A session's sub-sessions** (`sessions.sub-sessions`): in the merged list
  (`kuvo/setup/sessions/list/events`) a session's row has `subSessions`, the ids of its
  subagents, its side chats, and the sessions and reviews it started, on any computer: those
  waiting on you first, then those at work, then the newest. Each has its own row in the list, with
  its title and state. Archived ones are left out, and a row without the field has none. The box
  that makes the merged list works them out from the rows it has; computers never send them to
  each other, and `kuvo/sessions/list` doesn't say them. A box without the feature says only a
  session's `subagents`.
  A client that draws them under their session follows the list with `started=under`: a session
  another started is then left out of its project's list, or `chats` (`shown`, `total`, `more`),
  where that one is in the same list. It keeps its own row while it's pinned, when its starter is a
  bot, archived, in another project or itself listed only under another, and always in `pinned`. A
  session over one at work or waiting on you is ordered as those are. The cursors of these lists
  give their pages the same way.
- A row of the merged list has `agent`, the coding agent it runs on by its id (`claude-code`), for its
  mark. None where its computer doesn't know or doesn't say.
- **The sessions bots started** (`sessions.by-bots`): a client that keeps them apart follows the
  merged list with `started=under&bots=apart`. The projects' lists and `chats` then leave them out
  (`shown`, `total`, `more`), and say how many there are in `byBots`: `total`, `working` and
  `unread`, all of them and not only those shown. One you pinned stays in its list, and one that
  waits on you is in `needsYou` as ever. A project's `updated`, and so `projectOrder`, count your
  own sessions alone. An unread one of theirs has `byBot: true` in `unreadSessions`. One that a bot's session started in its turn is a bot's too (`line`), also where its
  row names no `bot`. Each has its row in `sessions` all the same.
  `kuvo/sessions/page?project=<key>&bots=only` gives them in their order, with a cursor for more.
  Computers tell each other nothing for this.

### What waits on you

One rule, the box's (`asked`): a permission or question from the session or its subagents,
a vault ask, a browsing ask, or a work ask. Older computers may still send a sandbox card. `needsYou`, a
project's `asking`, a bot's `now.asking` and `kuvo/waiting` all come from it. A question or permission
request routed to the bot that started the session stays on the session's ask stream and out of
`asked` and Activity's `asking`. Other requests for the user in that session still count. Each box counts its
own. A client adds them up across computers, but never adds the three areas together. A session
that waits on you is never counted as at work. A posted question stays on the conversation's
ask stream while its turn runs and counts toward `asked` only once the turn ends. A blocking
request alongside it still counts immediately.

### What a turn is doing

A running conversation says what its turn does now as one `activity: {line, steps?, unasked?, why?, order, phase,
mark, title, elapsed?}`: on `kuvo/sessions/:session/open`, `kuvo/peer-session/.../location` and
each of `kuvo/agents/api/session/active`, and as `session.activity.updated` (`data.activity`, null
when it isn't known any more) in `kuvo/agents/api/event`, told only as it changes.

- `line` is what a client draws: `{step, verb?, object?, running, look, kind?, failing?, nods, timed?,
  from?, elapsed?}`. `verb` and `object` are its words ("Running", "the tests"), said with a space between
  them, always as what goes on now: nothing here says what came of a step, also not that it failed.
  The box makes them from the tool and its input, for every agent. An agent's own description is
  said where it reads as plain words and isn't over 48 characters; it's never cut. A command is often
  several, also in loops and conditions: the most telling one known is said (tests, a build, a
  script, a wait before a read), and a name only where its place in the command is known. Of a tool
  nobody knows the line says "Working". A conversation can name a file or show a description. Wherever the shared notice
  mask detects a credential or a label looks like a key, the line falls back to the kind of work.
- `look` is what the bot does: `start` (nothing is known of the turn yet), `work`, `think`, `you`
  (it waits for you: "Needs your answer", or "Needs your OK" for a permission) and `shut` (no word
  from the agent for 2 minutes: "No word for 2 min", and nothing about work). `kind` says which work
  where that isn't plain work: `reading`, `searching`, `web`, `waiting` or `again` (the model didn't
  answer: "Trying again"); with `you`, `ok` says it's a permission. A client draws a `look` or `kind` it doesn't know as `work`.
- `failing` is there (true) once 3 steps in a row didn't work, until one does. One that failed is
  ordinary work and is never said; this isn't either, but a bot's face shows it.
- `step` tells which step the words are about, and `running` whether they name one at all.
- `elapsed` is how long what it says has gone on (ms), not a time of day: computers' clocks differ.
  A client says it only where the person asks, as by pointing at the line.
- The pacing is the box's, so every client shows the same line: words stay 2 seconds or longer, a
  kind of work 3, and a step is named once it has lasted 2. Quicker ones aren't, but several of a kind
  in a row are said by their kind ("Reading files"). Between steps the last words stay for 3 seconds,
  and then the agent is "Thinking". Of several steps at once the longest is named, one the agent only
  waits for after those it does itself. Waiting on you, silence and an end are said at once. A client
  draws each as it comes and adds no wait of its own.
- It comes only from what the agent did: a tool called, words or thinking streamed, a question open.
- For apps from before `kind`: `nods` goes up by one for what ended well since the line was last told,
  and `timed` ("{}") and `from` say from when they put `elapsed` after the words. A box from before
  it also sends `note` ("failed", "no word for 2 min"), and the past ("Ran", `running` false) after
  a step: a newer client says "Thinking" for the second and leaves `note` out but for silence.
- `steps` are those the turn has finished; none where the box didn't hear its start. A bot's chat
  shows none.
- `unasked` is there (true) while a bot is at work by itself: something other than the person
  started its turn, and they haven't written or answered a card in it. Nothing in the chat is on its
  way to them then. The line says the same as any other; why it works (`why`: "Working for Mira",
  "Woken by “Morning numbers”"; "Working on its own" without one) is said where it's pointed at, with
  how long it has been. It comes once the turn has lasted 2 seconds, stays for 1 at least, and gives
  its place to the usual line as soon as something of the person's is on its way. `why` is the box's,
  from what it wrote into the conversation, so it's the same for every agent; it's said once, on
  `session.execution.started`, and where a conversation is read, never with a change of the line.
  In a bot's conversation `session.execution.started`
  and `session.inbox.delivered` say it too (`unasked`, true or false), so it's known before anything
  of the turn is drawn. A turn that became the person's stays theirs. Without it (a session, an older
  box), the line is drawn.
- The higher `order` is the newer: a read never puts back what an event replaced.
- `title`, `mark` (`think`, `look`, `make`, `other`, `you`, `none`), `phase` and `elapsed` say the same
  as one sentence, for an app from before `line`. A box from before it sends only these: the client
  says the title. A still older one sends no `activity`, and the client shows `workingTitle`.

Group chats show only the kind of work on their own prompt. The serving computer reads the prompt
ID and activity together and compares that ID with the current grant. A different prompt can only
say the speaker is busy. Missing IDs give no activity. A group gets fixed words such as “Reading
files”, “Searching the files” or “Running a command”, the same timing and kinds, and no tool input,
reasoning, call ID, description, file name or step count.

Peers ignore activity from older senders without the `by_kind` marker. On `kuvo/group_chats/:id` the host supplies
the grant’s `speakerPrompt` to the serving computer, which removes it before replying and supplies
`line` when the speaker runs there. An event of `kuvo/group_chats/:id/events` that only changes
the line has an empty message page and the next `sequence`. A gap means something was missed.

A client alone knows when it can't hear the computer, and says that in the same line. It draws one
line of one height for a running turn and no row for each step; a finished turn leaves the count
of its steps, which opens them.

### What's at work

One rule, the box's: a subagent is at work while its agent keeps it going in
the background, or while its own turn runs and what started it is at work; any other conversation
while its own turn runs or a subagent of it is at work. A command one of them only left running
never makes it so (`running` still says it, for what waits for all of it to end: the command is in
its Processes). The session list says it on every row (`atWork`), a project's `working` and a bot's
`now` count by it, the Subagents tab lists by it (`active`), and a
conversation's Activity feed (`kuvo/work/background/<session>`) says `atWork` for what's at work
besides its own turn: a command it left running, or a subagent at work that isn't waiting on you.
A bot's other sessions never count there: they're rows of their own. That feed is Activity's one
feed: a bot's conversation also gets its bot's sessions at work and those that ended
(`finished`). A client draws these as sent; only for a box that doesn't send them does it keep
its older reading.

A session started by another session can be waiting for a command. The active
row keeps the client state `working`. Its quiet `sinceShort` and its section line
say “waiting for a command” until the command and any automatic follow-up end.
It counts neither as a question nor in `finished`. This doesn't change the
sidebar's `atWork`. A TCP listener in the command’s own process tree releases
the starter only if its port falls outside the range the system assigns for
port zero. That range is 49152–65535 on macOS and Windows. On Linux, Kuvo
reads `/proc/sys/net/ipv4/ip_local_port_range` and falls back to 32768–60999.
The service stays in Processes and only its owner hears when it ends. Without
that evidence, Kuvo waits for a reported command up to the existing six-hour
limit. With no command signal the turn's outcome stands.

Each section of Activity comes as one line (`{words, count, mark}`): `activity.line` for its
sessions and `commandsLine` in that feed, `line` in `kuvo/work/subagents/<session>` and in
`kuvo/wakes`. `words` are drawn one right after the other, `count` is everything the line opens,
what ended too and whether or not it's listed, and `mark` is `waiting`, `failed` or `working` (none drawn for another). A client
counts nothing itself. The feeds list the latest that ended (60 sessions, 100 subagents); the rest are read as they're scrolled
to (`work.finished.pages`: `kuvo/work/background/<session>/finished`, `kuvo/work/subagents/<session>/done`). A session on a computer that can't be reached is in
`activity.lastSeenSessions`, never in `finished`: draw it as away, with `activity.awayWords`.

- A bot's `state` is what the bot itself does, which its face acts out; its sessions' and
  subagents' work is only counted (`working`: "1 at work" and the green mark). It's the first of
  these that holds: `needsYou` (it or a session of its waits on you); `thinking` and `working` (its
  own conversation's turn); `blocked` with nothing at work
  (its own conversation's last turn stopped on an error or a limit, not seen and not run since; a
  session it started that failed is no news of the bot's: its own row says it); `done` (a turn
  ended well that you haven't seen);
  `asleep`; `idle`. So `working` may be above 0 with any of the last three: whether anything of a
  bot is at work is `working`, never `state`. A box from before this said its sessions' work as
  the bot's `state`. Vectors: `box/test/fixtures/bot-states.json`. `longWork` beside `done`: the
  bot's own work it ended took five minutes or more, as this box saw it (ten before beta 107).
  `asksOk` beside `needsYou`: all it waits on is your OK, not an answer (its sessions' rows say it with the
  same name). `failing`: its own conversation is at work and three steps in a row failed with none that worked
  since (`failing` on its row), or its model doesn't answer (`retrying`). All three are left out when they don't hold.
- The words under a bot's name are `lastReply`, what it said last, and `line` where that's left out:
  while something needs you, or its computer isn't heard. While the bot is at a turn by itself,
  `lastReply` is why it works instead (`why`, "What a turn is doing"), unless its message is one you
  haven't read. Other computers are told it so too, in the row a turn's start and end send anyway, so
  one from before this shows it as it shows a message. What a client is told changes once the turn
  has lasted 2 seconds, and stays for 1 at least; the box waits, the client doesn't.
- A bot shows offline while its computer's `reach` is `away`: that's the client's to show. Seen
  (`POST kuvo/bots/<id>/seen`) clears `done` and `blocked` on every client. With `?visit=<ms>`, how
  long ago you came to it, its Activity lists as new what ended since you were last there, on any
  computer (told twice, a visit counts once); `&left=<ms>` says how long ago you left it on this one,
  where that wasn't told. A client sends it
  as you come to the chat and as something new shows while you watch, never while its window is in
  the background, and nothing as you leave: that goes with the next one.

### Models

- A coding agent's account name is the box's `account.name` (and Accounts'
  `metadata.accountName`, Usage's `title` / `card.title`): current plan and login
  or local label. Where the agent's name or mark is already shown, draw the box's
  `account.shortName` (or `metadata.accountShortName`, Usage's `card.name`) instead.
  Keep the login before cutting the plan. `agentName` is just the installed program's name.
  The optional plan is absent when it could not be read anew; never restore an older plan
  from a cached label. Older boxes may omit `metadata.accountName` or supply older titles.
- A model `runs`, or has `missing`: `model` (pick one), `signIn`, `key`, `install`, or `gone` (its
  account is signed in but the model isn't listed any more). `gone` is said only when the list is
  known to be complete. A model the box can't speak for yet is left out, and a client neither
  refuses it nor asks for a pick.
- `starting` is the model named, if it runs and isn't retiring; else the engine's default; else the
  first that runs. `known` says whether each side could answer. `listing` names accounts still
  listing their models, whose models a client doesn't refuse. `unavailable` entries may carry
  `state` (`notRead`, `reading`, `timedOut`, `unreadable`), why a coding agent is still showing
  only its usual aliases; the client words it and never parses a model name for it. The same rule
  decides `list_models` and starts from other computers.
- Starred models (`models.starred`) are setup-wide: the main keeps them, and a member passes a change
  on to it (`503`, or `409`, with a message while the main can't save it).
- A model's `speeds` and its provider's picked `speed` (`models.speed`; Codex's Fast today) are each
  computer's own. A picker shows Standard | Fast only for a model with `speeds`. With none picked,
  the box asks for nothing, and the agent's own settings decide.

### What a typed message means

Kuvo has no typed keywords or commands: what's written goes to the agent as written, "/" and "!"
included (to Claude Code too, which runs none of its own commands on it). A client sends a draft through the conversation's box with `POST kuvo/sessions/<id>/draft`
(`typed.draft`), once for each `id`. The box checks the model first, then sends. The answer is
`send` (it went), `restore {text, error, action?}` (put the text back and show why) or `ambiguous`
(the box can't tell whether it went).

### A message's parts

- A client sends fields, never blocks: `POST kuvo/sessions/<id>/send` (`messages.send`). The box
  writes what the agent reads, and keeps the parts in `metadata.kuvo.parts`. Clients draw from the
  parts, and never read or write blocks.
- What the agent reads, in order: the words, then blocks for the answered widget, the agents named with `@` (`<named-agents>`, from everyone the box lists then),
  the review comments, and the files note. A `@` name the box doesn't list is refused (`409`), never
  dropped. For a group chat, a client sends only the words (and the `pasted` marks of them), and the chat's own computer writes the
  block. Vectors: `vectors/message-parts.json`, [fixture](../box/test/fixtures/routes/names/agent-naming.json).
- Older messages have no parts: `POST kuvo/messages/parts` reads them, once each, before the page
  shows.
- **A message's files.** The box says what each of your messages carries as `attachments` (on its
  transcript row, its delivered event's `message` and its queue item; see
  `box/crates/kuvo_protocol/message_files.rs`): name, kind, size, where, and where its `[name]`
  stands in the words. Clients draw those and never decide which `[name]` is a file; a row without
  `attachments` is from an older box.
- **A file's address.** Each of those says `uri`: the address a client opens it by (`kuvo/file`),
  on a computer's disk (`file://`), by the rule a queue item's `attached` lists its files by: its
  own `file://` address as sent, or its path's where that's in the box's attachments folder and
  there. A file carried inline has none (`null`): its `file` is the message's file whose own bytes
  are it (a `data:` address, or `data` with its `mime`), never repeated beside it. A path the box
  doesn't keep (gone, or never its own) has none either: a client says it can't bring that one
  back. Clients bring a sent message's files back by these (↑ in the composer); files without
  `uri` are from an older box, read by their `file` and `path`.
- **Pictures on another computer.** With `file.pictures`, `kuvo/file?uri=…&picture=chat` can
  return a picture reduced to a 1120-pixel long side. Its content type carries
  `kuvo-source=<sha256>.<width>.<height>.<length>` for the original. Without that parameter
  the body is the original. Asking for `withMode=1` always selects the original.
  `kuvo/file/preview` accepts `picture=tile` for the smaller attachment rectangle.
  On either route `known` is the lower-case hex SHA-256 in `kuvo-source` when present,
  otherwise the SHA-256 of the previous body (the original or a native tile). After checking the file and the request's limits, a match returns
  200 with no bytes and `kuvo-same=1` on the current content type, including the current
  mode when requested. Only that marker permits reuse. Older peers omit the feature or
  the extra query fields and exchange ordinary bodies.
- In `words`, each quoted line is `> line`, then a blank line, then the answer; pictures are
  `[Image N]`, counted from 1 in attach order. Files go to the client's own computer's box as
  `file://`, to another's as bytes. One that can't be read, or is too big (over 50 MB, or 100 MB in
  all), stops the send; it's never quietly left out.
- **Pasted parts.** A client marks what was pasted (over 14 lines, or 1,500 characters) as
  `pasted: [{start, end}]`, UTF-8 byte offsets in `words` as sent (a draft's `message.pasted`, in
  its `text`). The box keeps them in `parts.pasted`, of the words it keeps: moved past trimming
  and a quote, leaving out any outside them, off a character's bounds or out of order, and all of
  them when it keeps other words. Clients draw each apart (monospaced, folded); without them a
  long message folds as words. The Rust box only; an edit in place drops them.
- **Whose a message is.** `metadata.kuvo.person` on a waiting message and its transcript row: `true`
  for what the person wrote or answered in one of their own apps, on any of their computers and
  phones; `false` for everything else, also of a kind a client doesn't know. The box that takes the
  message sets it, over any it came with; an agent calling a route itself gets `false`. Clients draw
  only `true` as the person's, and anything else as a line from whoever sent it, else from Kuvo. A
  queue item says the same by `from`: `null` for the person's own. A message from before the mark has
  none, and is read as before.
- **What the box writes in.** The box's own messages to an agent (its sessions' news, a late answer of yours) are user messages marked `metadata.kuvo.note {from, line}`.
  Clients leave the `line` out of the conversation, Find, copy, export and history. Sessions' news
  (`metadata.kuvo.news`) and wake-up cards (`metadata.kuvo.wake`) are drawn as given. OpenCode and
  agent notes (`synthetic`) show nothing. Each `idle` ends the reply and its group of steps even
  when the next turn starts with an empty note.
- **Subagents.** A subagent's session is a session: read it, `steer` it, `…/interrupt` it. Never
  interrupt one to change its model. A coding agent's subagent says how it takes messages in
  `metadata.kuvo.messages.via`: `direct`, `parent` (relayed through its parent), or `none`.

## Conversation outputs

The setup Outputs route and its events stream report `total` (all matching rows) and
`imageTotal` (matching pictures) before pagination. They do not change with `before`;
`kind=picture` has equal totals. Follow `next` to retrieve more rows, without adding
the counts across pages. Absent counts mean an exact total is not available (for
example an away computer or an older computer with an incomplete page), not zero.

A conversation's pasted pictures are listed as soon as they're found and recorded afterwards.
A row's `latest.hash` is null until recording finishes. Its ID, version and bytes already work,
and the events stream sends the rows again with their hashes.

## Work

Bots lead sessions; this is how the box keeps that work.

An Activity session row in state `asking` may carry `asking: {messageID}`: the message in its
lead’s conversation that tells of the exact pending ask. When the work watcher is to tell a lead
of an ask, Activity holds that asking row until the news has an assigned message ID, so the first
asking row names it. Asks not told as news, or older already-told asks with no saved news ID, have
no such association; never substitute earlier news. The message may still be in delivery. Answering removes the association from current Activity,
and another ask names its own news. Other computers receive the same Activity facts.

- A bot's session and everything under it carry `kuvo: {startedBy, by: {bot, name}, depth}`, and a
  client marks rows by `kuvo.by`. Each report of a session is told to its starter once, however it's
  heard.
- **One channel.** Where a session's starter is told of its finish (`wake` has `finished`), each
  request of the starter's (its task, or its `send_message` to the session) is told of as its first
  turn ends, in a `[Session finished]` that names what still runs, kept in `run/work/wakes.json`
  until it's sent. With nothing running, that answers it. Otherwise the request stays open (`open`
  in `run/work/told.json`, whose `through` says up to which turn's end all was dealt with: only what
  came after it is news), and the first turn that ends with nothing left running, whoever began
  it, sends the final report and answers it. A `run_in_background` command counts as running until the
  turn its end wakes has begun, also across a restart of the box; not while the session's queue is
  held, and at most 30 minutes. What still ran can also end with no turn after it: the
  final report then goes once the session had time to go on by itself. A report carries the last
  message of each turn since the one before, in order. While an open request's session says more
  with something still running, that waits for the final report; after 30 minutes with no turn it's
  sent as it is, and the request stays open. A message of the starter's to an open request is told
  of at once as its own turn ends, and one final report answers both. What runs past the background
  work limit no longer holds a request open: a turn that begins after that is none of it. A message that waited for the session's turn to end is a separate request
  with its own report. When a usage limit pauses work that Kuvo will resume automatically,
  the starter hears `[Session paused]` with the reset time if known. The request stays open
  through retries. Continuing after the reset belongs to that request and its finish answers
  it once. A limit without automatic resume or another failure is told once and leaves the request
  open: the next end with nothing left running finishes it. A stop answers it. A stop, a failure
  and archiving also tell what the session said since its last report, as no turn may follow.
  Kuvo begins no turn for what ended that Claude Code already handed its model: one that
  ended in a turn under way before Claude Code asked the model again (`status: requesting`). Once a request is answered, what the session says
  in later turns is told of too, the same way, where it says something new: those it begins by itself
  (what it left running ending, a timer) and those of other agents' messages. The user's own turns
  aren't, nor what the session does by itself after one of them; the
  user's own turn isn't told of as it ends with something still running (it waits for the final
  report, or those 30 minutes), nor when it fails. A `send_message` from the session to its starter isn't
  delivered (the tool says why), and the session is told so in its own instructions
  (`kuvo.started`). A question from its question tool reaches the starter at once, every part, and
  `answer_ask` answers every part (`answer` gives words for one part, else JSON by part number).
  Session news and `list_sessions` use the same short ID for each open ask. `answer_ask` accepts
  this or the original ID. It accepts an omitted ID only when exactly one ask is open.
  An answer without an ID is sent only live. It never waits for a computer to reconnect,
  when the session may have a different question.
- **One entry of news.** A news message names its sessions (`metadata.kuvo.note.sessions`), and
  its `line` each one and what it did last ("“Build” finished · “Plan” asks something"). News
  still waiting unread in the starter's queue goes into the next: that one is sent with its lines,
  then it's taken back, so the queue holds one entry of news. News already on its way to the agent
  is left to it. Queued news waits behind every other message queued: the user's go ahead of it,
  unless you placed it yourself. An ask is steered, so it's read at the next step.
- **A starter on another computer** gets the same news as a note letter, kept in the outbox until
  its computer has it, and sent on where the starter has moved since. With `work.elsewhere.ask-turn`,
  a letter carrying questions names a return session in `note.askTurn`. Its computer gets a read
  reply (`read.askTurn`, `answers` names that letter) saying only `ended` or `blocked`. The session
  checks whether each ask is still open before acting. Older starters get ordinary news and
  their computer's next updated idle row is the only indication that a turn ended.
- **Late news.** A report that couldn't be sent is dropped a week after its session ended. One sent
  over an hour after that says how long ago it was, in words fixed as it's first sent.
- **Homes.** The box remembers where each departed conversation lives now, by the newest word: its
  own moves, peers' `moved`, a letter's `lives`. A conversation the box still has always beats a
  home.
- **Answering asks.** A bot allows only what its own conversation could do without asking. **A
  session in Ask First always asks you**, whatever the bot's mode, on every computer.
- **Stopping.** Stop, `stop_session` and Stop All follow one rule, whatever the session is doing
  (working, waiting at a usage limit, asking, at rest): everything it would do by itself ends. Its
  turn, what it left running, its own wake-ups and watches, and its wait for a limit's reset go; a
  bot's schedule isn't a session's and stays. What waits in its queue is held. With nothing held, a
  message starts it again; else Resume does. The queue keeps who holds
  it (`heldBy`), and `resume_session` lets go only what the lead's own stop or a failed turn holds:
  what the person stopped or held, or nothing says who did, is left to them, also at a usage limit's
  reset or on another model.
- **Another model for a session.** `switch_model` is the model picker's own change
  (`POST kuvo/agents/api/session/<id>/model`), made by the session's starter, and adds a `system` row
  to the conversation that says who switched it. Whoever makes it, a turn under way goes on on the new model once its
  step is done, as another attempt of the same turn: it doesn't end, so nothing is told of a stop and
  the queue stays as it is. (On a box up to 0.8.0-beta.103 it counts from the next turn.) It waits for a
  summary, an open question and what the turn left running; where the agent can't be stopped
  between steps, it counts from the next turn, and the tool's answer says so. At rest nothing starts,
  except a queue that waits at the old model's usage limit, as with the picker. A usage limit is the model's its turn ran on: a turn that
  ends at one after the switch goes on at once on the new model, and its starter isn't told it paused.
- **Limits you set** (`atOnce`, `perDay`, `depth`, `tokensPerDay`). Each start is noted before the
  check, so starts at the same moment count each other.
- **Background work.** The conversation follows its own turn through the owner's runtime
  and execution events. A lead's count also includes sessions at work under it.
  `[Session finished]` names any commands and helpers still running when the turn ends.
  Their end sends the final report (above, "One channel"); one that ended as the turn did, and that
  its agent is still to go on with in a turn of its own, holds the report until that turn ends. A one-off wake-up that the session
  scheduled for itself within the request, due within the background work limit of it,
  continues the request and holds its report until that turn ends. Repeating wake-ups
  and watches do not. The user's late answer (`[The user answered]`) to what the session
  asked within a request whose finish was told re-opens it and sends one more report.
  The process list and output read the same shell on its box. The box validates the session
  when resolving a shell by ID after it leaves the active list. Claude Code supplies a live SDK
  tail and a final output file. Codex reports liveness through its terminal list and output
  through command events. The terminal list supplies neither an exit code nor past output.
  Antigravity tracks background timers as subagent
  work. Grok Build reports subagents within a turn. The agent's final `session.idle` clears the
  session's turn from Activity. Any remaining background work counts separately.

## The coding agents' state

The Rust resident runs the coding-agent adapters directly, starting agent processes as needed.
There is no shared restarting/down state: failures are reported by the affected request
or conversation. On resident replacement, the agent holders and OpenCode server can keep running;
the next resident takes them up again. Clients reconnect to the resident as usual.

## Updates

- **Releases.** A box takes only releases signed by a key pinned in `kuvo_keeper` (`UPDATE_KEYS`, `manifest.rs`).
  `boxes.json` is `{manifest, signature, key}`: an Ed25519 signature over `"kuvo-box v1\n"`
  followed by the manifest's bytes. The pack's `box.json` lists each file's SHA-256. A box holds the newest signed release and passes it on to its peers
  (`release` mail, in 30,000-byte parts), checked against the signed hash.
- **Each computer switches by itself.** Its keeper prepares the newest signed release beside the
  running one, checks the staged pieces and switches when ready. After 0.8.0 a release
  signs `released` and omits `switchAt`. A keeper still waits for any later signed `switchAt`
  and rejects a malformed one. Computers that were away catch up when they return.
  The switch is one rename. If the new release doesn't start and answer within two minutes,
  the old one comes back. Running turns and background work finish first. Staging, or being
  behind, never blocks ordinary work. Rows carry the box's
  `line` and `phase` (`getting-ready`, `ready`, `switching`, `done`, `off`), which only move
  forward. `update.fleet` is still advertised for older computers' barrier flow.
- **What an updater is doing** is said only by its own computer, never worked out from its version.
  Its announcement carries `computer.updater`: `doing` (`preparing` or `installing`; absent with
  nothing under way), and `check`, `checkedAt`, `problem` and `release`, what its last look found.
  It's sent when one of these changes; `checkedAt` alone goes with the next announcement. A
  computer behind the release that says nothing under way has a row in state `behind`, without a
  `phase`: draw no spinner. An older one has no `updater`, so nothing is said of its checks.
  `setupUpdate.updating` names the computers under way. A box without it also says `updating` and
  `getting-ready` of computers that are only behind: draw those as behind.
- **Update All (Rust).** `POST kuvo/update {"now":true}` on any computer asks its keeper for a fresh
  feed check. It cannot override a signed delay. Draw the optional `setupUpdate.reason` and
  `setupUpdate.behindReasons[key]` from Computers, rather than deriving a reason from versions.
  Draw `setupUpdate.title` and `words` where given; a box that gives no row a `line` is older and
  says neither them nor a row's `status`, `compatibilityNotice` and `makeMain`.
  Per-computer update fields remain for older clients.
- **Never** in another folder than `~/.kuvo-code`. Never while the engine is stopped on purpose, or
  the version is unknown. Never to an older version, or to the same version unless the files
  differ. Never over an update that's still on trial.
- **Repair** restores missing or changed files from the signed release the box runs, by SHA-256,
  and never changes the version.
- **The health judge.** An update on trial is confirmed after five minutes of `kuvo/info` answering
  with every feature it had, every server answering, and nothing restarting more than three times.
  A piece failing three looks rolls the code back (never the data), and that version rests a day.
- **The coding agents while it works.** Each agent's process runs under a holder that outlives
  the resident. The new resident takes the holders up where they are (`run/agents-handover.json`
  the resident making way writes there the turns that go on, with what they were asking and what was approved), so a restart never cuts a turn. A turn waiting
  to start its agent again, its process confirmed gone, is left there too: only the new resident starts it, once.
  On `hold/1` (box to holder, `docs/architecture/rust-box.md`), an answer to the agent's request may carry
  `answers`, the SHA-256 (hex) of that request's line; a holder refuses it if another request is open
  under its number, and older holders ignore the field. Notes after a message are its proof of arrival;
  holders keep any note key they don't know.

- **The installed app (Windows, Linux).** The computer's updater updates it, after the box ([how](../docs/architecture/updates-unstoppable.md#the-installed-app)).
  `apps` in the manifest is optional, and a reader passes over an entry it can't read. The app
  writes that it's open in its own folder; one from before that posts its version and process to
  `kuvo/box/app`, which writes it there. `update.waiting` in that route's answer is the version that
  opens once the app restarts, `update.held` why it still waits though the app restarted for it (a Mac's),
  and `update.back` says once that a version didn't open. `update.busy` says that the computer looks for a
  version or makes one ready, `update.preparing` that it makes one ready. The open app follows
  `kuvo/box/app/events`, only on its own computer; with a box from before that,
  `appCheck` on this computer's own row changes when the app should ask again.

### OpenCode program updates

The Rust box lists OpenCode under Coding Agents (`opencode-agent`), separately from its provider
sign-ins, with the same version, update and install actions as other agents. It updates from
OpenCode's own releases, not a Kuvo release. The legacy `kuvo/info` engine pieces are
installed/running versions, not a release target; Accounts supplies update availability.
Only one server uses its data: active operations
finish before the next installed version is started.

**Compatibility only:** `engine`, `engines`, `downgradeSafe` and the per-system engine build
catalogue in `box.json` / `boxes.json`, plus the accepted `selftest --engine <version>` invocation,
remain for updates from older Rust releases and the TypeScript bridge (which still need the
historical runtime). New Rust releases probe `selftest` alone and never fetch the engine
catalogue. Remove these fields and the obsolete invocation when updates from those readers are
no longer supported. Historical Mac import reads the 2.2.6 schema as data.

## Usage

### Usage settings from any computer

PUT `kuvo/agents/api/kuvo/usage/settings` works on every computer. One that isn't the setup's main
one sends the units it's given to it as one edit (`scopedOfflineEdit`, whose `fields` are all kept or none)
and answers once the receipt (`offlineEditReceipt`) and the main computer's copy are back. If that computer
is away or doesn't answer in 8 s, the edit is taken back and the PUT is refused (`503`), its message
naming the computer; one whose Kuvo doesn't know the unit gives `409`. A unit changed meanwhile is in
`stale`, and then none of them is kept. An agent's change (`settings_change`) isn't taken back: it's
made once the main computer has it.

### User-set usage caps (`usage.pause-caps`)

Usage settings' versioned `pauseCaps` unit has `default`, `accounts` (keys from Usage's row IDs),
and `conversations` (session or bot IDs), each with `session` and `weekly` percentages.
Missing/null inherits; zero is off. Read/patch defaults and account rows through Settings › Usage.
The pinned usage card reads `data.accountCaps` (`default`, `accounts`, `based`) from GET
`kuvo/agents/api/kuvo/usage/settings`. When present, PUT the same route with
`{accountCap:{account,minutes,percent,based}}` for one row ID and 300 or 10080 minutes.
Use 5 through 95 in steps of five, or zero for Off. An explicit account choice applies to
all conversations on the account. A stale version returns 409.
For a conversation, GET `kuvo/agents/api/kuvo/usage/settings?conversation=<id>` returns
`data.conversationCaps` (its text rows, `can`, `based`, `own`, `follow`); for a bot add
`&session=<id>`, the session whose plan is shown. Each row has `short` (its name beside a meter) and
`meter` (`used`, 0 to 1; `near` its cap) or, with no current reading, `unread` (why, in words): never
draw an empty meter for it. `cap` (`percent`, `from`) is the one in force, absent where it's off, and
`stricter` says whose it is where it isn't the row's own or Settings'. Read again on each line of
`limits/events`, which a new reading, a passed reset and a changed cap all send. PUT the same URL with
`{window,value,based}` (window `session` or `weekly`; `value` as typed: `65`, `65%` or `off`, or
`inherit`) or `{follow:true,based}` to clear both. The box parses and refuses in its own words, and
answers 409 when `based` is stale. Members send the edit to the main computer and return
the accepted version. If confirmation takes too long, a 409 can still be followed by acceptance.
Read again on 409 and keep following limits events. Settings › Usage rows are typed the same way.
The box decides each effective cap and uses accepted readings, not projected Usage meters.
A queue's optional `limit.cap` distinguishes a user-set cap from provider rejection, and its
optional `from` (`own`, `bot`, `default`, `account`, `lead`) says whose cap it is;
draw `line` and `limit.said` as for other limits, and keep the existing Send Now action.

## The usage note

- `GET kuvo/analytics` says when the first-launch usage note is due (`noteDue`) and gives its
  words (`note`: `title`, `words`, `more` for the link to `list`, `keepOn`, `turnOff`) and `closesAfterMs`.
  A client draws them as given, never over the first minutes, Chief's first question or What's New.
- Turn Off sends `PUT kuvo/analytics` `{"enabled": false, "noted": true}`; Keep On, its close, or
  `closesAfterMs` counted only while the window is in front and the pointer isn't over the note,
  sends `{"noted": true}`. Following the link changes nothing. Until one of those is sent the
  box sends nothing, and the note is due again at the next launch.
- `sending: false` with `why: "waiting"`: the switch is on in this computer's copy, but its main
  computer hasn't said since it connected that it still is, so nothing is sent yet. A client says
  so and reads it again.

## Notifications

- Each box tells only its own news, once, and words every notice itself. No client words a box's
  news.
- What counts as news (`box/crates/kuvo_work/src/notices`): a reply to you; any question, permission or
  failure; and what a bot says by itself (a wake-up, a watch, another agent's message), unless it is
  nothing for you (“In a bot's own chat”), up to 3 an hour and 12 a day. A plain conversation's wake-ups,
  watches and replies to another agent never count, though they still leave it unread.
- Words: one short sentence, never a command line, a path or code. Bodies are cut at a word to 100
  characters; titles and box-worded lines to 60.
- Categories: asks are `permission`, `question`, `ask` and `blocked`; news is `finished`, `failed`,
  `report`, `message`, `update`, `usage`, `skill-updates` and `skill-found`. A category a client doesn't know is
  shown plainly.
- `data.analyticsKind` is the notice's kind as `docs/telemetry.md` words it; a client clicked
  through sends it, as it is, as `notification_acted`'s `kind` (`POST kuvo/analytics/events`), and
  leaves `kind` out where a notice has none.
- The notice history also serves system notifications. The box marks conversation news
  (`finished`, `report`, `message`) with `data.bell: "0"`, including older entries and copies from
  other computers. Clients must never list or count these in the bell, but still post system
  notifications as before. Other notices, including updates and usage warnings, remain bell news.
- Offer Open only for a session or a supported `data.open` destination. Both the bell and a
  system notification use `usage:<limits row>|<computer key>|<Accounts row>` to select that plan
  on the shared rail, falling back to the named computer’s Accounts row. The sender can be a
  different computer. `group_chat:<id>:<host key>` opens a group chat, whose own card has the ask.
  `item:<id>` opens a Work Queue item. `marketplace-skills` opens Marketplace, at
  what the setup has, and `look:<text>` opens it on what that text leads to. A `skill-found` notice
  comes once from a computer that looked again at a pasted link after GitHub made it wait; nothing
  is added by it. A `skill-updates` notice has one body naming the skills with new versions; it is told once
  per check that finds versions not told before, and never twice for the same versions.
- An `update` notice's data names its agent (`provider`, and `service`, its mark) and says `update: "available"` or
  `"updated"`; `action: "update"` where a client may offer Update (`POST
  kuvo/agents/api/kuvo/updates/<provider>`). The box marks one the agent did on its own with
  `system: "0"`: the bell lists it, and clients never post it as a system notification.
- `kuvo/notices` lists the last ten minutes, oldest first, plus still-pending agent updates
  and blocked sign-in notices. A blocked notice with `data.signInWait` identifies one account
  on its owning computer. The owner withdraws it when the last wait clears. It ages out
  after seven days, subject to the usual history limit.
  `kuvo/setup/notices/events` merges them with their owning computers. Ordinary system
  notifications are posted once by `id`, and none on the first read. An agent update with
  `data.pending: "1"` is shown even on the first read: its stable `id` identifies this
  computer's notice, while `data.notice` is the updater's ID. `data.computerID`,
  `data.computerName`, and `subtitle` name the owner; `data.version` is the offered version and
  `data.from` is the installed (or previous) version, when known.
  At most one update row per program and computer is served. When its computer reports
  `data.updateState` (`"available"`, `"updating"`, `"updated"`, or `"failed"` with `data.updateError`),
  that is the authoritative state of the row, including after a reconnect. Its ID stays the
  same for the offered version and its result; a newer version supersedes it. Clients use the
  owner name even for results, and only the origin's reach state for offline indications
  (the merged box supplies `data.awayReason` only when away). The box supplies the existing
  action/status words in `data.updateLabel`, when there is a button or progress label.
  Update progress reported by the owner is not inferred from a client's polling connection.
- With `notices.retained`, the bell is a projection of the latest full feed, not an append-only
  list of new events. `data.seen: "1"` means no new dot or system notification, not removal;
  `pending: "1"` still identifies a retained update. POST `kuvo/setup/notices/seen` or
  `kuvo/setup/notices/dismiss` with `{"ids":[...]}` (the merged rows' IDs), or POST
  `kuvo/setup/notices/clear` with no arguments on the computer serving the feed. Dismissal
  wins over seen, and Clear All dismisses the bell rows known to that computer, including
  cached rows from computers that are off. The decisions converge across computers and
  survive restarts. Update notices also leave when superseded or no longer applicable;
  ordinary news retains its existing time limit and usage warnings expire with their reset.
  The older DELETE `kuvo/agents/api/kuvo/updates/notices/<data.notice>` on the owner
  only marks the update seen. On older boxes, that DELETE removed the notice.
  `telling: false` means that box sends no new system notifications until it runs.
- The owner filters session question/permission notices against its live requests (by
  `data.requestSession` or `data.session`, and `data.request`). An answer or cancellation
  removes the matching notice from its next publication, regardless of who answered. A Vault ask
  is told the same way (`question` for an item to give, `permission` for one to use, `data.request`
  its id, names only): it leaves once it's answered on any computer, taken back or ended.
  Where the Vault's saved requests couldn't be read, a `question` with
  `data.request: "vault-requests-unreadable"` says so in the bell while that lasts.
  `bellCount` counts the merged rows with `data.bell != "0"` (less what `hide` leaves out);
  `unseenCount` counts those without `data.seen: "1"`. Use the former for the header and the
  latter for the dot.
- `bell` is the bell itself, newest first: list its rows as given, never `notices`.
  Each row has its words (`title`, `detail`), where it opens (`computer`, `session`), `seen`, the
  agent's mark (`service`), an update's `computerName` (to lead a client's own failure, as `detail`
  leads the box's), and at most one `action` (`open`, or `update` with the agent's
  `provider`; `busy` is what to show once it's clicked, `again` after a failed request) or
  `progress`. `hide=needsYou,finished,bots,skillUpdates` asks for the bell as a device that shows
  those kinds nowhere: they leave `bell` and its counts, but not `notices`. A box from before it
  sends no `bell`.
- (Unverified) `kuvo/attention` lets a client hold the box's phone pushes back. No current client
  sends it.

## Pairing

A box shows a pairing link, as a QR code or as text:

```
kuvo-link://pair?v=1&relay=<relay URL>&host=<address>&key=<static key>&token=<16 bytes>&name=<name>
```

A device opens a session with `pair` set to the token. A token works once, for ten minutes. The
setup's main keeps the device grants (each a key and a pairing id). Every member forwards pairings
and removals to it by peer mail, and the main checks the asker again before it saves.

- Kuvo's desktop app pairs with no link: it asks the box on its own computer
  (`POST kuvo/devices/pair`, `kind: "desktop"`), which gets the grant from the main. The app's keys
  are its own, never given to a box; it learns each computer's `key`, `address` and `relay` from
  `kuvo/computers`. The same key gets the same pairing; a revoked key needs a new invitation.
- The routes keep the wire name `phones`; a grant's `kind` is `desktop` (or `phone`). A removal
  names its pairing, so an older pairing id can't revoke a newer one. A grant's `by` is the key of the
  computer that let the app in. Every computer refuses a grant whose `by` names no computer of the
  setup. Removing a computer takes its grants out in the same save, and the main takes out any other
  such grant once, and any without `by`. None of these are put in `removed`: the app pairs again with its
  own computer. Another computer goes on taking a grant without `by`, as its main is of a release from
  before it: once that has it, it ends them. A committed removal closes the
  device's sessions, and reaches away members with the setup's membership.
- `kuvo-box uninstall` first has the main revoke this computer's desktop key, and reports the
  uninstall unfinished until that revocation and the cleanup are confirmed.

## Windows box primitives

- **WSL.** A WSL 2 box is a Linux box (Linux paths, process records, Unix sockets), which knows
  it's in WSL by the kernel release (`microsoft-standard`, `WSL2`). `kuvo/info`, `kuvo/computers`
  and peer announcements may carry `wsl: {version: 2, distro?, host?}` (`host`: the Windows
  hostname).
  `sshDistro` in `kuvo/computers` means: reach the box with
  `wsl.exe -d <distro> --cd ~ --exec /bin/sh .kuvo-code/bin/kuvo-start route-to` (or `route`); a
  distro name is ASCII letters, digits, `_`, `.` and `-`, starting with a letter or digit, at most
  80 characters. A hidden Windows task holds the Linux keeper at sign-in. Changes polls repositories
  on Windows drives, and ignores mode-bit differences there.
- **Paths** on native Windows are sent with forward slashes, drive or UNC share included
  (`C:/Users/Ada/P`, `//Server/Share/P`). A client sends back the same spelling, case intact. The
  box refuses relative, current-drive, device and extended paths, streams and dot segments.
  Vectors: `vectors/file-addresses/windows.json`.
- **Profile and processes.** A native box lives in `%USERPROFILE%\.kuvo-code`, once the profile's
  owner SID and ACL are checked. Process records pair `pid` with `startIdentity`, the process's
  creation FILETIME as a decimal string. A missing or mismatched identity gives no right to attach
  to the process, signal it or remove its record.
- **Private IPC.** Named pipes `\\.\pipe\kuvo-<hex>`, where hex is the HMAC-SHA256, keyed with
  `run/socket.key`, of `kuvo-local-ipc-v1`, NUL, the user SID, NUL, and `ssh` or `holder:<id>`.
  Pipes are made with a user-only DACL and `PIPE_REJECT_REMOTE_CLIENTS`. The client checks the
  server's SID before it sends a key. Framing and keys are as on Unix.
- Auto is unavailable. Its reason is `windows` on Windows and the legacy `sandbox` elsewhere.
  Show the words the box supplies.

## This computer's box

A box keeps itself running with no client. Its keeper (`bin/kuvo-start keep`) starts the resident box
again when it ends, unless it was stopped on purpose
(`run/stopped`). On a Mac, Kuvo Helper (`mac/helper`, which holds no box logic) runs
`serve --resident`, keeps the box's keys in the Keychain, and draws Kuvo in the menu bar
from `kuvo/box/at-work`. On installed Windows and Linux desktops the resident draws the tray
from those same facts. With `box.tray`, local clients follow `kuvo/box/tray/events` even while
the icon is hidden. Older Helpers always show it. The desktop app reads `run/serve.json` and talks
to the box on loopback ([one client process](../docs/architecture/one-client-process.md)).

- Kuvo Helper gives `serve` a line of JSON on its stdin (the vault's secrets) and keeps it open.
  Closed, `serve` stops, and its agents with it. After `{"returns":true}`, a line before it's closed
  (macOS's Quit & Reopen), it hands them over to the next, as in an update. A `serve` from before
  0.8.0 ignores that line.
- `box/kind` says `mac` or `machine`; anything else counts as a machine.
- A box that an earlier Kuvo Code installed in the app's folder moves itself into `~/.kuvo-code`
  (`box.rehome`, `kuvo-box rehome`). The box decides and does each step, journalled so the move
  can be cut short and resumed. The app only shows it.
- `kuvo-install status|new|move|fresh|update|restart`, which a release carries, is how the app learns what a
  computer holds and puts a box there. It decides nothing itself. `status` says `"switching": true`
  while a release is put in place or tried: a box that's down then comes back by itself. It
  says `"moving": true` while the box that runs brings data over to its version and may not answer.
  Where moving an earlier Kuvo Code's data failed on a Mac, the answer that says so, and `status`, carry
  `startFresh: {title, says, confirm}`: what to ask, a paragraph each, before running `fresh`. That makes
  a new box without the data, which stays where it is. Show it only on a move that stopped, beside
  trying again. Once `fresh` has begun it's gone from the answers: `status` then names `new`, which goes on
  with it. `fresh` is refused where no move was tried, or where the moved box was in use. A step of a move with `waits` (words to show) waits for the person, as for macOS's password.
  On Linux and Windows `status` names `new` for a box that's set up and doesn't run (quit, or stopped
  by anything else), unless something is bringing it back. `new` then starts it as it starts with the
  computer, with what it has: `failed` with a `message` to show, or `waits` while another starts it.
  `restart` ends a box that runs but doesn't answer (one that answers is left alone: `"result":
  "nothing"`, with `"moving": true` where it's bringing data over), and what keeps it starts it again;
  where the next one couldn't write its files it's left too (`"result": "failed"`, with a `message`). Windows has no shell for it: the
  app runs the carried `kuvo-box.exe install-windows status|new|move|restart <release> <root>`, which
  answers in the same lines and starts the box by its sign-in task. Uninstalling from Windows asks
  the box (`kuvo/removal`), or where it isn't running `kuvo-box.exe uninstall-windows describe|keep|all
  <root>`, whose `describe` is the same sheet, or `{"running": true}`. On a Mac the removal moves the app
  to the Trash as its last step; the app asks the program it carries how that ended (`kuvo-install-bin
  removal-ended keep|all`): `done`, with a `line` to show where something stays, or `failed` with a
  `message`.
  On Linux the app is installed and Kuvo removed from a terminal (`kuvo-box install-app`,
  `kuvo-box uninstall-linux`, which asks the same `kuvo/removal`): both speak to a person, not a client.
- A box that hangs is started again by what keeps it, or by the updater beside a shell keeper: after
  two minutes awake without any answer to `GET kuvo/info` (a late one counts), or three at one step of
  its start, or half an hour while it says it's bringing data over; at most three times an hour, and
  only where the next one can write its files. Its agents run apart from it and go on.
- A server that hangs (it doesn't answer, sleeps and uses under 2% of a CPU, at every look for ten
  minutes) is stopped and started again by whatever keeps it, at most three times in six hours.
- OpenCode writes a session's metadata whole. So only the computer's box changes
  Kuvo's keys in it, one change to a session at a time: it reads it all, changes its own keys and
  writes it back.

## Per area

What a client must know that the routes don't say.

- **Projects.** Each box keeps its own projects, and every client reads and changes them there. A
  client files a session whose folder is listed in `worktrees` under that project, never as a project
  of its own. A `removed` project shows again only when one of its sessions comes back.
- **Chats.** A chat is a conversation with no project. A session's `kuvo.chat` mark, naming its own
  folder, makes it a chat wherever it's read. A mark naming another folder is no mark. A chat in a
  folder other than its computer's chats folder (`chats` in `kuvo/info`) works in that folder, and
  a client's side panel shows it.
- **Settings.** Each computer keeps its own engine settings and keys, and nothing copies them. A
  box describes its own settings pages (`kuvo/settings`): its sections, rows by kind, and every word
  and icon by name. A client shows them under that computer, never one computer's under another's
  name. Changes are checked against the revision read, and go through the box's own routes.
  With `settings.tabs`, GET `kuvo/settings/tabs/:tab` and its `/events` give ordered snapshots
  `{id, sections, retryAfter}`. Each event replaces the snapshot as independent reads finish.
  With `?lines=1` on Overview’s event stream, a later event with `firstLine` changes only the
  first section’s `line` (empty clears it). Apply it before coalescing events for the display.
  A busy status marks work in progress. Section IDs and action revisions still govern changes.
  Treat an older computer’s `timedOut` section as pending and ask again. Without streaming,
  read again after `retryAfter` milliseconds. A cached tab from an unreachable computer is read-only.
  With `settings.room`, Storage is one page: a meter (`whole`, `parts`), then what can go. A row
  may be `measuring` (its size isn't known yet, or not all of it), in a `state` (`going`, `done`, `failed`),
  or open a list to `pick` several from, whose items say `can` or why not. A form's choices may
  have an `aside`, a `note` and their own `submit` words.
  A choice row with `look: "rows"` has its choices one under the other, each with its `line`. A
  choice with `confirm` (`title`, `body`, `button`) is asked first, and one with `divider` stands
  after a line in the menu. A choice that is a model has a `place` ("Only on This Mac, old-mini")
  when one of your computers certainly doesn't have it. A title with `mono` is what someone typed. A row whose
  `value.layout` is `add` is itself the button of its one action. A form's choice with `look: "menu"`
  is picked from a menu, and `deletes` names the row's action that its Delete button runs. A client
  that knows none of these draws the row as any other.
  The Vault's page has every bot once, in `bots` (`elsewhere`: on another computer). A form with
  `rest` has a field `bot-<id>` only for the bots that may use its item: a client adds one for each
  other bot, with `rest`'s `value`, `choices` and `can` (with `here`, only for those not `elsewhere`).
  A choice field whose `many` has `all` offers all of them, those in its `value` first. A form without
  `rest` is an older computer's, and has them all.
  A page whose settings file can't be read has one row, `settings-unread`, which names the file and
  has what helps as its actions.
  Accounts' actions specify placement (button or menu); sign-in sheet actions carry
  `accountAction` (kind, side, account, name, label, sheetTitle), and other actions use the normal
  section action route. `busyWords` are the words while the action runs. An install may return
  `nextAction: {row, action}` for the offered sign-in, with its own `accountAction` where no row
  offers it. An `accountAction` may name the `computer` it signs in on (another than the one
  answering), a `note` over its ways (whom to sign in as) and its agent's `mark`; a form's choice may
  have one too, which its button opens instead of sending the form. A form with `behind: true`
  closes once it's sent, and its row's `busyWords` say how it goes. A menu's action may have a
  `heading` over it. `versionWords` is the version slot, not part of the row's line; `standing: {words, icon?}` says beside it how that version stood when a person last checked.
  `every-account` is Accounts across all your computers, each account once. Rows with
  `value.layout: "everyAccount"` may say `value.where` (the computers that have it, where one
  doesn't; `value.whereAll` names them where that's a count), `value.provider` (OpenCode's id of the
  provider, whose mark the row has; the group's `mark` is its agent's) and `value.troubles` (`words`, `detail`, and the row's `action` that puts it right there,
  or `why` there's none). A row `pageAction` is drawn beside the page's title (`value.main`: it's
  what to do first), a row `said` as a line on the page (`value.busy`: still being asked). The page's
  `needs` is said beside its name while something there needs the person.
  An agent's catalog row can include `metadata.signInEndsAt`, the latest expected end in Unix
  milliseconds. A single Accounts row also keeps it in `value.signInEndsAt`. On the combined page
  each confirmed `value.on[]` target can have `signInEnd` with `earliest`, `latest` (Unix milliseconds),
  `days` (remaining 24-hour periods to the earliest end, rounded up and floored at zero),
  `computerName` and, when offered there, `action: "signInAgain"` on the source account.
  The range is advisory. Missing or stale readings give no forecast.
  On Accounts, a group whose first row has `value.layout` set to `program` starts a separate card even without a
  group title. Its `signIn` rows keep their own action IDs. A healthy sign-in's `title` is the
  account's name (login, label, or “Default account” when none was read); `value.glyph` is
  `person` or `key`, and an optional `value.chip` is the quiet chip beside it (`Free plan`,
  `API key`). Its `line` says nothing of the plan; a named key may keep its label there. A
  program’s `value.details` holds the
  redacted diagnostic and modal labels. Show the output only on request. `agentsDown` is a banner.
  Model choice rows send displayed `words` (including the chosen thinking level). Secret rows
  send `words` and `secretWords`; meters' windows send `words`, `level` and `resetWords`, with
  `wordsChangeAt` (Unix ms), when `resetWords` next read otherwise: a followed page or tab comes
  again then, and a client that doesn't follow reads it again.
  Where supplied, send `action.was` unchanged.
  <!-- COMPAT (2026-12-10): older clients read individual sections and raw account, model and usage routes; keep until the tab client migration is released. -->
  A search is asked of each computer's box (`kuvo/settings?q=`), which finds on its own pages (a row also by its `keywords`, never drawn); a
  client keeps no index of them. An `open` row with `integration` opens that integration's sheet in
  Integrations (the same on every computer); a row's `logo` is a picture route of the same box,
  drawn before its title.
- **Choices for every computer.** With `settings.away`, the sections `models`, `new-sessions`,
  `agents`, `browser` and `permissions` are the same on every computer of a setup. Draw them once, from the
  box the window is on, and send changes there. It writes them into its own settings and sends them on;
  while the main computer is away they count here and wait. A row's `said: {words, undo?, wordsChangeAt?}`
  is a line under it: who changed it elsewhere, or that others don't have it yet. `undo: {title, value}`
  is an ordinary change of that row to `value`. On `permissions`, `start` is how sessions start on
  every computer, and `start:<key>` on one that's different (`same` as its value takes that away);
  a row `rule-…` is what's always the same, in every mode. `computer` and
  folders stay each computer's own. The section `away` has what's another computer's own, a group for
  each by its key, with rows like `other-computers:<key>`: draw a group on that computer's page only
  while it can't answer, and change it through this box. A computer on an older Kuvo keeps its own
  choices, and the page's notes name it.
- **Your time zone.** One pick for all your computers, carried in the agents mail. A pick is counted
  past what the box had, and is at least its time in ms. The higher count wins, then the name that
  sorts later, so every box keeps the same one. Until you pick one, each box goes by its own clock.
- **Personalities.** One library, met box to box. For each personality, a removal wins over any
  change and stays noted; otherwise the change counted highest wins, then the words that sort last
  ([fixture](../box/test/fixtures/personalities.json)).
- **Approval.** Kept on the box with the conversation: `askFirst`, `acceptEdits`, or
  `fullAccess` (only once confirmed on that computer). A mode picked in a session is that session's alone; how new
  ones start is picked in Settings, for every computer or for one, and Full Access picked there is
  confirmed on those. A new bot starts in Full Access, and making it confirms that there, unless it was
  turned off there. It fails closed: Full Access works as Ask
  First while it isn't confirmed. Each turn and each ask goes by the lower of the session's mode and what
  the computer it runs on allows then, and `effective` says that one. A session that moves is settled as it
  arrives, before anything of it runs: one that was never set to a mode starts as a new one there does.
  One made on a computer before that had modes goes on there as it ran, by its own rules, until its mode is
  picked: it reads as Full Access, asks first once Full Access is turned off there or can't be read, and
  asks before each Vault command. Nothing is written into it, so a branch or a copy of it is a new session.
  What runs by itself, like a watch's check, goes by the same mode each
  time: where that asks first, it waits, its conversation is told, and the list of its watches says so
  (`waits`), unless the person was asked as it was set there or allowed it since
  (`POST kuvo/wakes/<session>/allow`, from their app alone, with the check they were shown). Auto isn't offered in this version; a conversation saved in Auto
  keeps it and works as Ask First. It stays set to what you picked, and comes back to that once it
  can. A client draws the modes its box offers.
- **Working outside the project** is Ask by default on every box. Your settings' rules still win.
- **Git.** A repository's own settings never start a program when the box runs git there. Every
  client asks the box a folder is on, and no client runs git for it. A discard sends the `stamp` from
  `kuvo/git/files`, and is refused (`409`) if the file changed since. New files go to the Trash.
- **Worktrees.** Kuvo puts away worktrees it made: by itself after 14 days without a session or a
  change to a file (after a day, longest unused first, while the disk is almost full), when the
  last session in one is archived, or when Storage is asked to. What only that folder has is kept
  first. Kuvo keeps new files, changes and otherwise unreferenced commits in a private pack
  under `box/put-away-git/`. Only existing base commits are pinned in the project under
  `refs/kuvo/bases/`. Ignored files go in `box/put-away/`, except installed packages and
  build output. It's then listed as `restorable`. One that's in use, or holds something that can't
  be kept, stays, and the Storage page says why. It comes back by itself, for every session in it,
  as soon as something needs its files: a message, a terminal, Changes, Undo, opening a file.
  Looking doesn't bring it back: `kuvo/file` and `kuvo/file/info` answer from what was kept, and
  `kuvo/file/info` with `open=1` is asked before a file is opened in another program. Deleting its
  last session deletes what was kept, never a branch.
- **Bots on another computer** (`bots.held`). Any box takes a change to a bot that lives elsewhere
  (`202 {held}`), and delivers it by id, once. Each field carries its age, so no box reads another's
  clock, and a field changed there since is never overwritten by an older one.
- **A bot without a name** (`bots.make.unnamed`). `POST kuvo/bots` takes one with no `name`: a template's
  has the template's, any other is called after the start of its `job`, with a number where one of your
  bots is called that already, and is asked to name itself. An empty `name` is still refused (`400`).
  An app sending the first chat message separately can pass `firstWords` in place of `job` for
  free text. This gives a provisional name (empty if already named) and suppresses the greeting.
  Older computers ignore it. The app sends the message once as usual.
  Without `startJob`, a bot with a job is told nothing yet. Send it its first message yourself.
- **Pinned** (`bots.pins`). `kuvo/bots` and its events say `pins`: the bots and group chats pinned on
  top of the sidebar, in `order`, by id, the same on every computer, and how many can be (`most`). Without it
  they couldn't be read: say that, not that nothing is pinned. An id a client doesn't know yet is of a
  computer that hasn't said its bots, however long it's away. While nothing is pinned and Chief may be one
  of those, nothing can be pinned (503, in words). `waiting` names the main computer while something pinned here hasn't got
  there: it's away, or (`updates`) it has to update first. `PUT kuvo/pins/<id>` pins one or moves it
  (`{before}`), `DELETE kuvo/pins/<id>` unpins it. Chief is pinned for as long as nobody pinned or
  unpinned anything. `order` lists every bot of `bots` and `elsewhere` by id, in the order to draw them on
  every computer: Chief, then by when each was made, wherever it lives (those of an earlier Kuvo, which
  doesn't say when, last). It never changes because a bot works or moves.
- **Chief** (`bots.primary`). `GET kuvo/bots` and its events can name `primaryBot`
  (a bot ID from `bots` or `elsewhere`). Follow its ordinary conversation; no separate greeting
  call. Absence is not a request to create one, including on a joined computer. `primaryComing`
  (`true`, optional) beside no `primaryBot`: it's still being made, or its computer's bots are still
  being read, so a client that opens it waits, for a while at most.
  `primaryOnboardingDone` is optional: true stays true, false means still getting started, absence
  means unknown or no primary.
  `primaryGuide` (optional; absent from an older box: draw nothing extra) says what to draw
  around Chief's conversation. `signIn` while Chief's computer says no coding agent is signed in
  there and he isn't on a model of OpenCode's, on the computer `computer` names where Chief lives
  elsewhere (then nothing else is said). `comes`
  while he has no model and something that will answer is on its way: what's sent to him waits for
  it, so the composer stays, with `words` in it; `name` is what comes, for a sentence. Without
  `comes`, draw `signIn` in the composer's place.
- **Chief on a free model** (feature `free.model`), for who isn't signed in to an agent. `free` in
  `primaryGuide`, only while nobody is, Chief is on this computer and nobody put him on another of
  OpenCode's models, says where that is: `offered`
  (nobody asked), `coming` (`now` says what's being done), `failed`, `learns` (every free model may
  learn from what it's sent: ask first), `none`, and `given` once he's on one. `words` is Chief's
  own sentence and `label` the button's, which is `POST kuvo/free-model`, with `learns: true` where
  the state is `learns`. It's answered at once and followed in the guide; `DELETE` calls it off. The
  box installs OpenCode for it where it's missing, and starts over with none asked for. Once someone
  signs in to an agent, Chief goes on with that one's model.
- **Bringing bots over** (`bots.import`, [contract](../docs/architecture/bot-import.md)). Ask the
  computer holding the source, never another. A client draws the box's groups, chips, notes, faces
  and states as they come and sends only the person's choices; on `reason: "previewExpired"` it
  previews again, applying at once only if the new preview is the same. `POST kuvo/bot-import/apply`
  starts a background run kept by the box and returns immediately (`409` if one is already running);
  follow it on `GET kuvo/bot-import/run/events`, check or resume with `GET kuvo/bot-import/run?open=1`
  (clears an already-seen finished run), retry one failed bot with `POST kuvo/bot-import/run/retry`,
  and finish with `POST kuvo/bot-import/run/done`. Live missing Vault keys are computed by the box
  on every run snapshot and on `GET kuvo/bot-import/reminders` (`bots.import.reminders`).
- **Vault.** The main computer decides the setup's list of items (names, sites, who may use each,
  never values). Every box keeps the list in a database beside the setup document, and the signed
  document says what it comes to (`vaultList`, with `vault.list`). Every box also keeps a sealed copy of each value it's shared with (`vault.copies`):
  a value goes between computers only as peer mail sealed to the one computer it's for, an item
  marked `onlyHere` stays on its own computer, and the activity stays in each box's own journal
  ([vault-08](../docs/architecture/vault-08.md)). No answer an agent or another computer can get holds
  a value: the box fills an item into a page, a command's environment or a temporary file. The vault's
  files are signed and counted by generation. Going back pauses agents' use. Only the local
  app can request `vault.export`. The box writes an unencrypted file and returns the path,
  count and exclusions. Never offer the retired `vault.backup` routes.
- **Artifacts and the Library.** Each box keeps its agents' outputs and
  what was handed to you. See [counts and pending hashes](#conversation-outputs).
- **Kuvo Account plans.** `kuvo/account/availability` decides what is on sale: with `sales: paused`
  sandboxes can't be bought and the waitlist stays. A plan's `includesLicence` says whether the work
  licence comes with it (Medium and Large).
  A plan's `pitch`, `points`, `note` and `recommended` are its words on Plans, drawn as sent; a
  plan without them (an older box or service) shows its name, price and size alone, none raised.
  Use `licence.onSale` independently of sandbox sales. When absent, require open sandbox
  sales and a `licence.available` that isn't false.
- **Signing in.** An account's state, line, actions and words are the box's. A client groups by
  `state` (an unknown one is `signedOut`), shows only `listed` accounts and unknown actions
  disabled, and never offers a way in of its own; a browser sign-in starts with `kuvo/sign-in/start`.
  Its page, instructions and code come in the start answer; a pending `kuvo/sign-in/status` may
  leave them out (OpenCode says them once), so a client keeps those it has until a status changes them.
  A coding agent's sign-in answers within seconds, also while what the agent needs is still loaded:
  then its `url` is empty and the status (with `wait=<seconds>`, answered as soon as there's news)
  names the page once it's there, with `message` saying how it's going until then. A failed one may have a `reason` (`noConnection`, `stalled`, `noRoom`,
  `damaged`, `installer`, `noPage`). Starting one again ends the one before it.
  A key can take as long: `addKey` with an `attempt` of the client's own (`key_` and random characters)
  is given up by `cancel` with the same `attempt`, until it's saved. An older box saves it all the same.
  Accounts discovers OpenCode's providers from its server on demand, never from the model
  picker's kept list. While discovery is still reading, `kuvo/accounts/catalog` leaves its
  provider rows out and says `engineDown.reason: "providersReading"`; ask again. A failure
  leaves them out with its own message. Where OpenCode isn't installed there are none; with
  `ahead=1` (the first minutes) they're the ones a release knows of, each signed out: install
  `opencode-agent` for the one that's picked, then start its sign-in, whose ways are read then.
  The coding agents' accounts remain independent. A client that can listen on its own computer's IPv4 loopback may request `browserReturn` on a box
  advertising `sign-in.forward`. For a pending attempt with `returnToBox`, it listens only on that
  port, accepts only the authorization page's callback and state, and sends the whole return to
  that attempt's checked `kuvo/sign-in/return` route. Stop on completion, cancellation or after five
  minutes; keep paste available. Settings' MCP action response names `startedFlow` only for a flow
  that action started, and accepts its checked return with that `flowId` and the initiating identity.
  A sign-in page on the box's own computer (a program's `127.0.0.1` start page) is never sent to a
  client elsewhere: the box follows it to the web page it leads to and names that page instead,
  whose return comes back as any other; one that leads to no web page is refused in words.
  A current provider key whose maker refused its subscription entitlement has state `ended` and
  line "Subscription ended"; the account stays listed and its actions stay available. An ended
  subscription has no rail circle. A missing or different key never inherits that refusal.
  For OpenCode Go, the newest explicit entitlement answer for the same key wins over older
  reads on other computers; a later read failure is not a change of entitlement.
  A coding agent's own row may offer `remove` (the agent itself, from that computer): it's always
  in the row's ⋯ menu, asked first in its `confirm` words, and goes as `DELETE
  kuvo/agents/api/kuvo/accounts/<its own id>`. A row with `section: "addCodingAgent"` is removed
  there: drawn apart, under Add a Coding Agent; its `install` adds it back. A conversation's model
  whose agent was removed says `missing: "removed"`, with `action.do: "add"`.
- **This computer as its Kuvo starts.** While it starts, or if it couldn't, the first run says
  `kuvo/info`'s `thisComputer` words (`starting`, `failed`, with Try Again), kept from the box's last
  answer, since it can't say them while it's down.
- **What to do first** (feature `first.jobs`). `GET kuvo/first-jobs` answers three cards for Chief's
  "What should we do first?", found in the person's own projects on that computer and worded by the box:
  `line` goes above them, and `jobs` holds them in the order they're shown. The first `found` of them
  are in a project: `changes` (not committed; up to four `files`, `added` and `removed` where there are
  any and they're known), `merge` (a branch that's ahead of the default one) and `left` (where they left
  off), those two with up to three `commits`, the latest first. The others fill them up to three, with
  no `project`: `folder`, `clone` and `new` (with `ideas`). `message` is what's sent to Chief for a
  card; `folder`'s has `{folder}` where the one the person picks goes. `clone` and `new` have `begins`
  instead: how the message starts, for the person to go on writing. `agent` (its account) and `service`
  (its mark) are who the job goes to: the agent that last worked there, where it's signed in or the only
  one on its way, else another that is. Without them nobody can take it yet, and the message names
  nobody. It only reads: nothing in a project changes, and nothing is sent or kept on disk. A folder the
  system asks about first (Documents on a Mac) is never looked into: a project there is told by its
  agents' own histories alone, `commits` being what was asked in the latest sessions. It answers within
  a few seconds with what's known by then: where it couldn't look everywhere and found nothing, `line`
  says that, and the next to ask has it look again. What was found stands for a minute otherwise, while
  agents and words are made anew each time, so a client asks again once an agent is signed in to.
- **Plan limits.** Rows with the same `service` and `identity` (a hash, never the account's id) are
  one row from any box: the latest reading wins for each window, a `problem` shows only when every
  box has one, and a peer unheard for 25 minutes is `away`. One computer reads each account; another
  takes over once its next read is two minutes overdue. The box supplies `level` (`calm`, `near`,
  `over`) and the words; a client sets no threshold. `rail` has one item for an agent's one account,
  and one shared item from two (its `strip`, a row each). `card.name` names the account, independently of the computer
  suffixes in row titles. The box decides what a card says, and a client draws it, absent on older
  boxes. Draw the account names and computers in the list and the selected account’s limits
  below it. Older clients use `strip[].line` for a summary on each row. The box groups OpenCode Go
  API keys when all three current windows report the same usage and reset times, and a key with the
  one website sign-in whose month resets at the same moment: one subscription, one row, in the
  menu's list too. Website sign-ins share a row only for the same member and workspace; a key that
  matches two of them stays on its own. A pause on a joined row holds for each sign-in in it.
  Draw every line in one way: `name` ("5 hours", "Fable · Week"), `says` beside it (when it resets,
  "paused", how old it is where that differs from the card) and the share used, a dash where
  `unread`. `pause` (`minutes`, `percent`, 0 when none is set) is on each limit that takes one, and
  `paused` on one holding turns now. `card.foot` is the card's one age and why it's old (`words`,
  `old`; `warn` and `why` when the last read failed), `card.about` a sentence no other part says,
  `card.action.words` why it offers its action. `card.who` tells an account from its agent's
  others, `card.fullest` is its fullest limit. An older box sends none of these: use `title`,
  `resets`, `age`, `updated` and `note`, which stay for older clients.
  The rail item names the account in `ring` and supplies
  its `meter` for the arc. Draw its `window`, `left`, and `tone` until its `freshUntil` when
  supplied (Unix milliseconds). `meter.tone: "unknown"` omits the figure. The box chooses an
  account with confirmed room first, then a used-up account with the soonest return. An older
  box omits `meter` and supplies `rows[].rings` for the arcs.
  `rail[].pinned` is the effective pinned row ID or null. `rail[].pinOptions` lists eligible
  row IDs, including signed-in accounts waiting for readings; it is empty for an agent's one
  account, which has nothing to pick, and its card shows no account row. Their `card.ringPin` supplies
  `allowed`, the action `label` when allowed, and `status` when pinned. Send
  `PUT kuvo/agents/api/kuvo/limits/ring-pin` with `{agent, row, based}`. Send the rail key as
  `agent` for both coding agents and providers. Use the row ID or
  null to clear, and send `data.ringPinsVersion` as `based` (a string or null). An accepted
  change returns the limits snapshot (200). A member awaiting the main computer returns
  `data.operation` and `data.status: "pending"` (202). Follow limits events for the accepted
  pin; only its receipt, at `GET kuvo/data/edits/:operation`, says one was refused. One still
  `pending` may yet be accepted, however long it's been. On 409, read the card again.
  An absent or signed-out account's stored pin is ignored.
  `selected` is the box's initial row suggestion. Opening another row has no bearing on the
  saved pin. `card.insights`
  (a shared item's `insights`, each naming its account and `row`) is what needs you, at most two,
  the most pressing first; `card.tip` is a row's tooltip; `card.action` is Sign In where a sign-in
  expired (a client opens its own Accounts; the tooltip names the computers holding the account);
  `lines[].resets` is the reset written short, how long from now ("2h 10m", "15d 5h"; older boxes
  gave a day and time ("Sat 08:00") within the week ahead). Every piece that names a moment has it
  finished, in the user's time zone: draw its `words` ("resets Sat 08:00") in place of its `text`.
  `data.wordsChangeAt` (Unix ms) is when the first of them reads otherwise: read the limits again
  then while they're on screen. Each piece's own `wordsChangeAt` says when it does. An older box
  sends `text`, `at` and `as` alone (`in`, `ago`, `time` or `date`), for the client to write; they
  stay for older clients. `card.updated` (a shared
  item's `updated`, the newest of its accounts) says when its newest numbers were read, a word
  whose `as` is `ago` ("Updated 3m ago"), beside the card's refresh (`POST …/limits/refresh`);
  older boxes send it only when every limit is current. From the first `card.freshness[].at`, a
  line past its `freshUntil` is old: show its `age` word (short elapsed time since `at`, then
  `text`) on it. `freshness[].header` is only for released clients. `card.unread` lists limits read
  longer ago than their whole window, after `lines`: draw each with its `words`, no figure. Older clients can
  still use `asOf` when all readings are stale (`rows[].card.stale: true`). `card.lines[].stale: true` marks
  an individual old reading, even on a card with another current window. The flags are absent
  otherwise (and on older boxes). On app wake or focus, send `POST …/limits/attention` with
  `{}` for a passive read without starting coding agents; older computers do not have this
  route. The ring uses the supplied `state` and `freshUntil` (including reset and failed
  reads), not a client age threshold. A reset is spent once, journalled first under the maker's request id.
  Grok Build's (`cursor`) `grok_bot` window is a pool of its dashboard, independent of a SuperGrok
  plan's own `weekly` window (`grok`); neither is a reading for the other.
- **Usage.** A client takes a service's totals from one box, never adding boxes together. The box
  that read a limit decides its notice. Usage settings are shared in one setup, each part changed
  whole, the newest (`{v, by}`) winning.
  Read `GET kuvo/data/edits?kind=setupUsageNotices` for explicit delivery choices. Edit only
  `underTenPercent` (previous pace choices are retained but ignored) with the returned
  revision through `POST kuvo/data/edits`. Values are `never`, `inKuvo` (bell only) or `background`.
  An absent field leaves the existing switch in effect on each computer. A pending receipt
  leaves the accepted choice in effect. Older computers keep using their switches.
- **Insights.** The box makes the whole screen (`…/insights/summary`); a client draws it as it
  comes. An answer with `asOf` is the last usable one for that query while it is being refreshed:
  draw its numbers and ask again shortly. A computer still sending its usage does not withhold
  numbers already counted here; `pendingComputers` names the parts still awaited. `settling` says newer
  numbers of this computer's own are being counted, and `madeAt` when the ones given were, if that
  count was whole. `behindComputers` names others whose latest may be
  missing: `away` (out of reach), `cutOff` (this computer reaches none of them), `older` (its version doesn't send usage) or silent, with `at`, when all of theirs last came, where
  known, and `computerNotes` says the same in words, a line each, for the page to show. Between two boxes with
  `line.usage-on-demand` the reader supplies a cursor, including for a last copy
  offered at rental drain with `sandbox.work`. A sleeping guest with a confirmed final
  copy needs no note. An incomplete one has `standby: true` and the time of its
  last known figures where available. Looking at Insights (this route, `plan_limits` with what was used)
  can ask the others for what changed since the saved cursor. Ordinary reads are coalesced for
  15 seconds, or two seconds while a page has `more: true`. A manual refresh can ask at once.
  The desktop screen can include `summary` on its pull, with the query key, period,
  time zone, first midnight, filters, optional computer and the digest `known` if held.
  Changing the query can ask at once. Only this opt-in permits an `action: "summary"`
  answer. It echoes the key and gives a digest and readiness. Changed `groups` are
  zlib-compressed JSON in base64, bounded by the peer mail limit and 8 MiB decoded.
  With `delta: true` beside `known`, a smaller reply may use `delta` in the form
  of `line.copy-deltas` over the uncompressed JSON. A reader checks the base, result
  and outer digest before replacing its groups. If the base is missing, it leaves
  out the option. A sender without that base gives the complete groups as before.
  They contain session and model sums, record titles, daily chart points and the
  preceding period's comparison totals, computed at the origin. In that query the
  groups replace all records of that computer. A complete record copy can replace
  them at `through`, absent where they include older rollups unavailable as calls.
  A short in-period delta can still arrive as a single record page. A sender that
  ignores the option uses ordinary pages. Partial counts are labelled in `computerNotes`.
  The daily copy uses the same pull with just the receiver's committed cursor, at most one
  page a minute while there is more. A final page already confirms receipt of all records
  through its cursor. The next screen read can use that cursor without an extra empty-page
  exchange. Older readers may still request a final confirmation.
  `updatingComputers` (`id`, `name`, `at`) are those whose latest is on its way: ask again shortly,
  and show the numbers as being updated. After 30 seconds without an answer they're in `behindComputers`. For 30 seconds after this computer starts,
  connects or loses its connection nobody is said to be behind but for its version. `insights/overview`, `sessions` and `detail` have both too. A `pull`
  for the accounts' hours too (`GET …/kuvo/usage`) has `usage`: `{digest, fallbackRevision}` of the
  copy kept. Other boxes are sent each change, and heartbeats, as before. `unpriced` and `partial` on totals and rows count calls with no known price, and calls whose
  agent doesn't give all their tokens. Peers sync
  usage records (`insights` mail), and each computer prices them with its own catalog. A `pull` with
  `packed: true` may be answered by a page whose `packed` replaces `records`: the same list, zlib
  then base64, a `key` of `engine`, `kuvo` or `native` standing for the hash the reader makes from
  the record. A page never has both, so a computer that can't read it refuses it and asks again.
- **The Work Queue.** Each item lives once, in its owner's queue (a session, bot, group chat or
  `usr_you`). The main makes every write. Each member keeps a read copy for lists and
  reads. While the main is away, the member shows a change at once with `waitingFor`
  (the main's name). When the main returns, the member sends the waiting changes in
  order for the main to apply. Keep the operation ID across attempts. Give a new call
  a fresh mail time. Replays of a refused call with the original time get the same
  refusal while the main remembers it (`queue/acts/records.rs`).
  A computer bringing its own queue sends pages (`copyMove`) and file chunks (`copyMoveFile`).
  Until then the others show its last report (`told`, read-only). Only set aside the items named
  by the acknowledgement (`copyMoved`) once the read copy has caught up. A change in flight
  needs a new move. Changing main within the same setup doesn't make a former main's copy
  a queue to import again (`queue/items/moving.rs`). The statuses are
  fixed (open:
  `needs-you`, `in-review`, `in-progress`, `waiting`, `todo`, `backlog`; closed: `done`,
  `canceled`), set by you or an agent. A session that took an item up shows it as `in-progress`
  while it works and as `needs-you` while it waits for you, in every answer and list. Nothing is saved
  or sent for that: each box works it out from the session lists, and the item's own status is back
  once nobody's at it. `needs-you`, `in-review` and the closed ones always show as they were set, and
  so does one set during a turn, until that session's next. The box decides what may be
  done (`can`, `why`), counts, filters and searches. Each item has one `#n` in its setup, given by
  the main. In a message, `#243` is an item when it starts a word outside code and links, not after
  "PR", "issue" or "step"; `gh:owner/repo#12` is GitHub's, read and never written. A hand-off is a
  change of queue, made on the main like any other. A list row says where it's drawn (`under`,
  `depth`), and `counts.lanes` counts each status as drawn.
  With `work-queue.items`, GET `kuvo/work-queue` accepts `glance=1&items=12,34`. The first 50 comma-separated numbers select
  current, non-deleted items visible to `owner`. An empty selection returns no items.
  The view includes the selected rows’ labels and owners, the usual statuses,
  priorities and colours, and empty picker and computer lists. A new mention
  refreshes a number last read over a minute ago. On an older box read the
  usual owner view at most once a minute, keeping only the named rows.
  The box words the queue: a list's `empty` is what it says when it lists nothing, for what
  narrowed it; an item's `activity` is its history, oldest first, each line in words (`words`) or a
  comment (`note`, its id among `notes`, with its replies' ids in `replies`); `finish` is its page's main button
  (none: no such button). `counts.badge` is its count, of Needs you items changed since the
  Work Queue was last opened on that computer: POST `kuvo/work-queue/seen` (`work-queue.badge`)
  when it's opened.
- **Marketplace.** Every write happens in the box. The setup's main accepts app definitions and
  reviewed skill bytes, and publishes them in signed setup state, so an offline computer shows the
  last accepted copy and catches up later. Credentials stay in each computer's vault. A refresh never
  changes what you installed. Retries of an agent's add carry the same `request`.
  Kuvo's list is taken only signed ([its key](../docs/architecture/security.md#the-marketplace-lists-key)).
  Its integrations, bots and New Bot's templates carry `digest`, and an add names the one shown: 409
  when the list has another by now, with an integration's card as it is in `app`. A skill's add names
  its `version` and `revision` the same way. `page.catalogLate` says that the list couldn't be checked.
  With `marketplace.sign-in-all`, use the coordinator's current computer to open each sign-in
  and send the browser return directly to that computer, never to the coordinator or shared state.
  With `marketplace.skills.add-to-kuvo`, POST `kuvo/marketplace/skills/add-to-kuvo` with
  `{folder}` (an absolute path to a named skill folder in another coding agent's skills on that
  computer). It copies the skill into Kuvo's store, refuses a name clash (409), and never changes
  the origin. The installed copy follows the ordinary Marketplace skill sharing rules.
  With `marketplace.skills.chat`, `skill-chat` begins a chat to write a skill in, or to change the
  one named (`skill`): `draft` goes in its message box, and with `session` that skill already waits
  there on a card to fix by hand. See [writing one](../docs/architecture/skills.md#writing-or-changing-one-by-hand).
  With `marketplace.look`, any pasted text goes to `look`: with `first` it's answered from the text
  alone, and `kind: "looking"` means asking again without it goes and looks (up to 45 s). An
  offer's `add` goes back to `look/add` as it came. `page` on the list has every row as it's drawn.
  See [what a pasted text leads to](../docs/architecture/skills.md#what-a-pasted-text-leads-to).
  See [integration sign-in routes](../docs/architecture/marketplace-sign-in.md).
  An integration's row draws what's missing from `signedIn` (`dots`, `short`, `action`) and its
  sheet's ticks and buttons from `pick`; a box without them is drawn with its `status` words alone.
  A token pasted there is held only in the open sheet's field, until every computer ticked has it
  or the sheet closes, and is never written by the client; the box checks it with the service first.

## The browser

**A machine's browser** is Chrome for Testing, pinned in the box (`box/resources/browser`). It's fetched only from
Google's bucket, over HTTPS with no redirects. Pinned builds have their size and SHA-256 checked
before unpacking. The Rust box also follows Google's Stable list at startup and daily; the pin stays
its minimum and fallback. A verified update is prepared beside the current build and selected on
the next idle launch. Sign-ins (`browser/profile`) survive new builds.

**The live view** (`browser.view`). `GET kuvo/browser/view` is a socket: a WebSocket on `serve`
with Basic auth locally, or a WebSocket request in a paired client's Noise session through the
relay (peers can't open it). A plain GET gets `426`. Opening the view starts the browser. Wait for
`Kuvo.hello` and the page facts. If the browser fails to start, the box sends `Kuvo.error` and
closes the socket.

- Text messages are newline JSON `{id?, method, params?}`. A request with an id gets `{id, result}`
  or `{id, error: {message}}`. Only the view's own methods are taken, never raw CDP.
- The box sends `Kuvo.pages`, `.viewport`, `.frame`, `.status`, `.pointer`, `.cursor`, `.dialog`,
  `.fileChooser`, `.external` and `.viewQuality`. Through the relay, a newer state for a page
  replaces one not yet sent. The client sends `Kuvo.view` (a null target stops pictures),
  `.frameAck` (only once a picture is shown), `.frameDropped`, `.go`, `.input` (CDP's input
  fields), `.upload` (50 MiB at most), `.hold`, `.claim` and `.dialogAnswer`.
- With `browser.panel-tabs`, a view sends `Kuvo.newPanelTab {panel, tab}` (the conversation
  ID, or empty for the landing panel, and a unique stable tab ID) and receives `{targetId}`. Its view, input and navigation
  resolve that tab ID in page facts (`panelTab`) and use its current target, not the global active target. Repeating creation with the same tab ID returns the existing target. `Kuvo.closePanelTab {tab}` closes only
  personal tabs. Disconnecting does not close them. Opening the same socket route with
  `?panelTabs=<encoded conversation ID>` returns `Kuvo.panelTabs {tabs}` (stable tab IDs) for restoration
  without launching an unused browser. Personal tabs stay personal and survive the task.
- With `browser.preview-tabs`, `Kuvo.newPreviewTab {panel, tab, path}` opens a local HTML file in a
  fresh isolated browser context (`Target.createBrowserContext` with an unreachable proxy and no
  loopback bypass), never in the default profile. The box confirms `path` is a regular `.html` or
  `.htm` file on its computer (a local path, not a network path), records the tab as a panel tab,
  and navigates that tab to the file itself (no separate `Kuvo.go`). Its page may read `file://` only
  from that file's folder and below; its popups are closed, its workers are held with the same file
  rules before they run, and its http(s)/ws(s) requests all fail. Preview tabs are not saved for
  restoration.
- Viewer input, uploads and dialog answers apply only to that socket’s current view.
- A panel showing a personal page sends its conversation ID as `session` in `Kuvo.view`.
  Only that conversation can use the personal page through this view. Switching pages,
  stopping the view or disconnecting ends that access. A task tab stays private to its
  owner even when a different conversation shows it. Tool arguments cannot grant access.
  Without a prior tab of its own, a conversation can use its single shared personal
  page even when another page is active. Turn cleanup leaves viewed pages open.
- With `browser.tab-overview`, each panel keeps its own selection. The computer's `active`
  can change on any tool call. A panel follows its own conversation's agent and popups
  opened by the displayed page. A different conversation’s activation never selects
  a page here. On reconnect use the same target, or the same personal `panelTab`
  after a browser restart. Wait for an agent’s blank tab to navigate before following
  it. If a web page disappears or comes back empty, keep its address in memory for
  manual reload. Pictures, the address and input use this selection. `Kuvo.pages`
  reports ordered pages with `label`, `placeholder` and `pinned`. Use `Kuvo.newPanelTab` with
  a fresh stable tab ID for each new address from the overview. `Kuvo.view` selects the page
  unless `follow: true` requests pictures without selecting. `Kuvo.preview {targetId, url}`
  returns `{preview: {targetId, url, data}}` with a base64 JPEG or null for unavailable data.
  `Kuvo.pinTab {targetId, pinned}`, `Kuvo.moveTab {targetId, before?}` and `Kuvo.closeTab {targetId}`
  act on Chrome target IDs. Omit `before` to move to the end of the pinned or unpinned group.
- A frame is binary: 4 bytes of big-endian header length, the header JSON
  `{method: "Kuvo.frame", params}`, then the JPEG. Through the relay, a frame over 60,000 bytes is
  dropped, never split, and the next one is smaller (`Kuvo.viewQuality`). A viewer has at most two
  unacknowledged frames. Local HTTP viewers get up to 60 fps at display scale (up to 4× and
  7680 × 4320 pixels). Remote viewers get up to 15 fps, starting at display scale at 100%. Oversize
  pictures lose JPEG quality first, then resolution, without changing the page's viewport.
- The latest local view or input sets the page's size, display scale and zoom. Other viewers fit
  that viewport. With only remote viewers the latest view or input sets it. An agent uses the
  same viewport and applies pending viewer changes between actions. Only an unwatched tab uses
  the agent's default size. A client asks you before it opens another app's URL. Vectors:
  `vectors/browser-view.json`.
- With `browser.zoom`, a page is shown at its own zoom. A page that needs more room than its viewer
  asked for is fitted: laid out at the width it needs, up to 1,400 CSS pixels and never under 48%.
  It's measured once it has loaded, and again after its place changed and stayed so, never while an
  agent acts in it. `Kuvo.zoom {targetId, to}` (`in`, `out`, `actual` or `fit`) chooses another, from
  25% to 500%, for the page's site on this computer. A chosen zoom is kept and wins over fitting; `fit`
  takes it back. `Kuvo.viewport` then carries `percent` and whether it was `chosen`: `width` and `height`
  are the page's own CSS pixels and `scale` counts the zoom in, so a picture stays as large as its place
  and coordinates stay the page's. A viewer maps input using the viewport that preceded the displayed
  frame, even when the next viewport has arrived. To limit relay traffic, a zoomed page starts at
  lower JPEG quality. Above 100% the cast also uses fewer pixels for the enlarged content.
- Passkeys are unsupported: an explicit passkey request sends `Kuvo.passkeyAsked {targetId, host}`
  once per page and site. `Kuvo.hello.params.passkeys` carries the outstanding target-to-host map;
  `Kuvo.passkeyCleared {targetId}` removes the notice when the tab closes or leaves the site.
  Existing and new asks for that host carry `passkey: true` for the recent request.
  A flagged request with a conversation also appears in its session asks. The card offers
  Decline (`reject`) and, for a manual action only, Done (`once`). Both routes answer the
  same live request. A viewer event alone never asks for an answer.

## For released Macs

What a box does only for released Kuvo Macs, 0.5 to 0.7.2 and 0.8.0-beta.1, which still
connect to machines; the 0.7.2 → 0.8 update path depends on it. Each item is marked in the code
`COMPAT(<version> <item>)`: `scripts/compat.sh` lists the code, `protocol/compat-kinds.txt` says what
each item is kept for. `scripts/test_compat_markers.mjs` checks the native code's markers; the native
compatibility tests use captured fixtures and released packs. An item goes as its kind says: on the user's word once no such Mac connects, or once what it
takes in has been taken in.

**Kuvo Code 0.5 to 0.7.2** (the box notes such a Mac in `run/attached`):
- Its files: it puts its own engine, bridge and keeper over the box's. A newer `run/attached`
  starts a repair from the release the box runs. Its phone link's copy of its bridge fails on the
  folder `bin/kuvo-link.js.new`, so it never runs its `setup` on the box's link. <!-- compat: 0.7 files -->
- Messages it writes itself (blocks and text, `…/prompt`, `queue/add` with `text`): the box still
  fills in the parts. <!-- compat: 0.7 own-envelope -->
- Its keeper: the box keeps its own copies of `kuvo-start` and `kuvo-launch`, and takes away the
  old watchdog's mark before it stops the engine. <!-- compat: 0.7 keeper -->
- Its browser's keeper compares numbers: the box's says `keeper: 51`, above all of them. <!-- compat: 0.7 keeper-number -->
- Its browser's pages kept across a stop, as addresses alone (`run/pages.json`). <!-- compat: 0.7 pages-addresses -->
- Its Stop (`run/stopped`) and its engine: an engine without `notes.box` is started again with
  the box's settings once nothing runs. <!-- compat: 0.7 engine-stop -->
- Its engine conversations, read and written through `api/…`, passed on as it sent them (on the
  Rust box, to OpenCode's one server). <!-- compat: 0.7 engine-passthrough -->
- Its visits (`run/older-mac`): they never hold the fleet's updates. <!-- compat: 0.7 visits -->
- Its settings, made the box's own by `kuvo-link.js box adopt`; until then the settings routes
  answer `409`. <!-- compat: 0.7 settings -->
- It leaves a machine's engine running while something waits there. <!-- compat: 0.7 leave-running -->
- It reads a bot's job from `bot.json`, so the box writes it there too. <!-- compat: 0.7 bot-json-job -->
- It gives the box its worktree records (`POST kuvo/worktrees/record`). <!-- compat: 0.7 worktrees -->
- Its kit (`bots/kit.json`, `wakes/timezone`, `KUVO_TZ`), carried into the box's own facts. <!-- compat: 0.7 bot-kit -->
- Its agents bridge's installs and copied sign-ins in `agents/runtime`, taken away. <!-- compat: 0.7 agents-runtime -->
- Its app updates with Sparkle (as do the betas before the Mac's updater did it): the versions after it carry
  Sparkle still and use it where their Mac's updater doesn't update the app, and the updater leaves an app
  that opened with Sparkle alone (`~/.kuvo-code/app/sparkle`); `appcast.xml` stays. <!-- compat: 0.7 sparkle -->
- Plan limits from before `rows`: each box's `accounts` keep peer readings' numbers. <!-- compat: 0.7 limits-own-numbers -->
- Its own group chats (`groups.json`), moved into the coding agents' bridge once. <!-- compat: 0.7 mac-group-chats -->
- Its Settings › Git, given to each box once (`POST kuvo/git/settings/move`). <!-- compat: 0.7 mac-git-settings -->
- The branch prefix a box kept in `box/git.json`, taken into its settings once. <!-- compat: 0.7 box-branch-prefix -->
- `kuvo-keys`: the Keychain items it made for this Mac's box, handed to the box's helper as the
  box moves into its own home. <!-- compat: 0.7 kuvo-keys -->
- The whole move of its sessions, settings and saved sign-ins into this Mac's box (`kuvo-link.js
  rehome`). <!-- compat: 0.7 move -->
- A box still in the retired app's folder, whose app ran the coding agents' bridge and wrote why it
  gave up (`run/agents-stopped`). <!-- compat: 0.7 app-agents-stopped -->
- Account discovery at first launch through `kuvo/accounts/found` and `kuvo/accounts/found/use`. <!-- compat: 0.7 first-launch -->

**Kuvo 0.8.0-beta.1:**
- Its letters and the messages it kept for an away machine, handed to the box's outbox. <!-- compat: beta.1 mac-letters -->
- Letters left in a machine's `run/outbox`, sent by the link. <!-- compat: beta.1 outbox -->
- `run/mac-agents.json`, removed. <!-- compat: beta.1 mac-agents -->
- It signs no documents: its peers list (`peers`, `legacy` in link.json) counts as its peers
  document, never passed on. <!-- compat: beta.1 peers-list -->
- `run/connected` and `run/present`, cleared as the bridge starts. <!-- compat: beta.1 connected -->
- It lets go of deleted bots by `bots/deleted.json`. <!-- compat: beta.1 deleted-bots -->
- It changes a machine's settings with `kuvo-link.js box read`, `box change` and `box key`. <!-- compat: beta.1 box-read-change -->
- It runs moves itself, over SSH: its `moved` is taken under the box's own word. <!-- compat: beta.1 mac-moves -->

**A box from before beta.31** takes this release once:
- During a TypeScript trial, the released keeper ends a server started before the new `kuvo-link.js` was written. <!-- compat: beta.30 old-code -->
- The released TypeScript keeper’s `kuvo-start rollback` moves a rollback's data aside before running its `restore.sh`. The Rust keeper rolls back the release selection only. <!-- compat: beta.30 rollback-data -->
- A Kuvo Helper from before beta.31 is handed over once by its `serve`. <!-- compat: beta.30 helper-handover -->

**Layout 4 setups:** older standby proposals carry the full projection, leadership certificates may
carry devices beside the roster, and a standby can be chosen before setup checkpoints exist. <!-- compat: layout.4 setup -->
