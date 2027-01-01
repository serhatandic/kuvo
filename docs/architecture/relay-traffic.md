# What the relay is used for

## While a desktop waits for setup approval

No peer mail changes. The setup service uses fixed-size tokens independent of the
number of computers or conversations. The empty 204 reply to a desktop claim saves
19 JSON bytes. Its version adds six bytes to the claim and each of the two reads
(display and decision), saving one byte even on immediate approval.
The applicant now collects every four seconds
and the issuer checks at most every six, only while showing that request.
In twelve seconds that costs 719 bytes (3 × 145 + 2 × 142), down from 870
(6 × 145).
Back replaces collection with a 143-byte cancellation. The last check costs 139.
Older applicants and command-line joins keep the old interval and need no checks.
The setup-code test in `relay/test` counts both directions.

## The whole bill

Two scripts, so a before and an after are counted the same way. Both run the relay's own code on
one computer, never against the live relay. Do `npm ci` in `relay/` first.

- **What is said**, situation by situation, by real computers with the scripted agent:
  `KUVO_BOX_BIN=… node protocol/conformance/relay-bill.mjs <plan> [--size small|real] [--out file]`.
  Plans: `alone`, `pair`, `three`, `five`, `lost`, `work`, `big`, `night`. `--only "a;b"` measures only the situations
  whose names have those words. A debug box also says what each message is about.
- **What it costs**, per message or request, with thousands of made-up computers connected through
  nginx and TLS: `node --experimental-strip-types relay/measure-fleet.mjs --computers 4000 --nginx`,
  and `--mix` for a whole load at once.

Not counted by either: Cloudflare, bare TCP answers, and an app's own connection to another
computer (one more, only while it asks that computer something).

An export on another personal computer uses encrypted mail only for the list and
renewals. `export_mail_for_fifty_gib_and_renewal` measures one request and all
reply frames with numbers and relay headers. For a synthetic 50 GiB snapshot with
800 chunks of 64 MiB and signed storage URLs, the list costs 74,970 bytes and
each renewal 40,345 bytes. With 3,200 chunks of 16 MiB the figures are 298,605
and 159,196 bytes. Renewals omit the keys, hashes and file metadata. The archive
and inventory come straight from storage. Export on the holder uses no peer mail.

On a repeated conversation move offer for the same generation, `ready` adds
`received` only when the destination has a contiguous prefix. At the 1 GB
limit (33,334 parts), that costs 17 JSON bytes once and saves sending up to
1 GB again. Nothing changes on the first offer or at rest. The transfer test
`a_restart_receipt_is_constant_size_even_after_a_gigabyte` holds the limit.

### Reading the resident's own totals

In a release build, look for `Relay hour (frames/bytes)` in the local
`run/serve.log`. Each nonempty hour has one line. A field such as
`in.sessionFollow=2/610` means two incoming frames carrying 610 bytes in
all. `out` is sent from here. The total includes both directions. Count one
direction when adding up a setup, since another computer counts delivery.

These are the resident's encrypted data frames including the 17-byte relay
header. They exclude WebSocket and TLS overhead, relay control messages
and connections made by other processes. A frame with several updates is
charged to the first recognized field. Unknown kinds count as `other`.
Only fixed kind names, counts and sizes are kept. Answer routes appear
only in the separate diagnostic for minutes over 5,000,000 bytes.

The existing frame and heartbeat checks fold the minute counters into
the hour. Nothing wakes to do this. The counters survive a socket reconnect.
While disconnected the next check can be late. A process restart loses
the unfinished hour. Nothing is sent to collect or report these counts.

### Drafts held for a sleeping computer

With a full 24 KiB sealed payload, the signed JSON body is 33,158 bytes.
A second draft sharing the start adds 15 bytes to its own body for
`wake: false`. Asking again after a refusal while the first draft is still
held costs 318 bytes and carries no message. The test
`a_hold_without_a_start_costs_only_the_flag` measures the serialized HTTP bodies.
The queue number and retry schedule stay on the sending computer.

The sender checks for a sealed decision before retrying a held start.
For a 20,000-byte draft, the signed acknowledgment with an acceptance
takes 966 bytes. A signed lookup takes 376 bytes and the answer 610 bytes.
`only_the_owner_decision_for_this_request_can_finish_it` measures these
HTTP bodies. For an agent letter among 12,001 receipts,
`one_late_receipt_asks_only_for_its_id` measures 136 bytes for the
question and 149 for the answer, including the sealed mail frames.

The custody cases in `relay/test/rust-rental.test.mjs` use two debug residents, the
local relay and ten 12 KiB drafts. Set `KUVO_TEST_CUSTODY_TEN_MINUTES=1` for
the long run. Each request and response body counts once, plus addressed
custody notices. The count includes checks for an owner's sealed answer and
requests to start the computer. It excludes HTTP headers, TLS and ordinary
peer mail. The Mac run compares five-second resends with the shared wake
schedule and an in-memory hold deadline.

In the short restart case on relay `0d79e5252e` with signed receipt lookup, the ten drafts
uploaded once each (173,555 bytes). Dropping a hold, a take and an
acknowledgment reply and restarting both computers and the relay cost
12 lookups (4,512 bytes) and 12 answers (480 bytes). Before recovering
the later holds by ID, nine duplicate uploads cost 156,213 bytes.

On the older relay at `aca46fbf56`, a sender that missed the decision and
restarted after expiry got HTTP 400 for its receipt lookup (376 bytes out,
2 back). The sender offered the same operation again. That cost one extra
start. The recipient kept one user message and returned its original decision.

| Owner over ten minutes | Earlier frames | Earlier bytes | Frames | Bytes |
| --- | ---: | ---: | ---: | ---: |
| Sleeping | 3,615 | 27,999,380 | 68 | 353,734 |
| Absent | 3,606 | 27,929,672 | 68 | 353,734 |
| Back halfway | 1,916 | 15,248,177 | 125 | 539,880 |

The first two runs each uploaded ten drafts twice, once per five-minute hold.
The uploads took 347,125 bytes and their replies 1,157. Twelve checks for a
decision and two separate start requests, including replies, took 4,782 and
670 bytes respectively. On return the owner downloaded ten payloads, down
from 46. The ten questions by ID and their replies were another 20 peer
frames and 6,373 bytes. The short
run bounds those at 3,200 and 3,800 bytes respectively. An older owner still
needs one same-ID request with the draft for each answer. No idle computer
asks for a receipt.

For the ten-minute restart case the owner comes back at 225 seconds so the
interrupted take is within a live hold. Even with the three lost replies,
the relay received just ten uploads and the owner took ten drafts in order.
Custody cost 107 frames and 367,445 bytes. The interrupted owner exchange
added 21 peer frames and 6,677 bytes.

### Drafts for an ordinary computer

In `protocol/conformance/relay-targets.test.mjs` the owner leaves the real
local relay before ten 12 KiB drafts are queued. Over ten minutes the
sender's outgoing WebSocket mail went from 137 frames and 1,610,241 bytes
(including 125 large frames) to 11 frames and 1,744 bytes after the draft
change alone. Skipping directory and reading traffic to absent computers
brought that to zero frames and zero bytes. The test requires zero delivery
requests and zero address checks while the departure is known, then all ten
messages once in order on return.

If reach is unknown, one check sends a 17-byte empty addressed frame between
two 44-byte self echoes, 105 bytes before WebSocket framing. The relay returns
both echoes and either delivers the 17 bytes or returns a 17-byte unreachable
answer. A fresh unreachable answer starts the first five-second wait itself.
After a failed empty check the interval grows from five seconds to five
minutes per computer. The stale unreachable case in
`engine-delivery.test.mjs` counts these checks even when the owner returns
without a visible announcement.

### One limits reader with four computers away

`protocol/conformance/usage-cards.test.mjs` starts six Mac debug residents on
the loopback relay. The main and a member stay connected. The member has
eight synthetic accounts and keeps the limits feed open. Each absent computer
has one old reset count. Set `KUVO_TEST_QUIET_HOUR=1` for the full hour
and allow at least 70 minutes in the test runner. These are complete outgoing
WebSocket frames addressed to the four absent computers, including framing.

| Sender in one quiet hour | Beta 106 frames | Beta 106 bytes | Frames | Bytes |
| --- | ---: | ---: | ---: | ---: |
| Member with the limits feed | 472 | 1,614,264 | 0 | 0 |
| Main | 268 | 65,964 | 0 | 0 |
| Both | 740 | 1,680,228 | 0 | 0 |

The member’s first two minute ticks each sent four 6,825-byte limits
requests. Each request carried the member’s local readings. The drafts
change alone left this burst intact. Of the member’s hourly total, 232
limits frames took 1,577,784 bytes. Each connected computer also sent
240 directory questions of 152 bytes. A separate run caught a main with
a missing Vault catalogue vote asking an absent voter every five seconds,
287 bytes per request. That vote is still required.

The short regression covers a full minute tick, a manual refresh while the
four are away and a single changed reading sent to the one that returns.
The returning computer’s first limits request signals that it can read the
answer. If that request goes missing, ordinary publication resumes within
one minute of seeing the computer again.

### Account plans

`account-traffic.test.mjs` runs debug residents with a local relay and a stand-in
account service. The table counts outgoing encrypted frames once, including the
17-byte relay header. Bytes include the whole heartbeat if it carried a plan hint.
The holder checks the session revision on `/me`. Neither the plans nor the
individual rentals are read on those twelve quiet checks.

| Local measurement | Peer questions before → after | Bytes before → after | List reads | Rental reads |
| --- | ---: | ---: | ---: | ---: |
| Quiet with one sleeping sandbox | 12 → 0 | 8,420 → 527 | 25 → 0 | 7 → 0 |
| Quiet with three live and two erased after restart | 14 → 0 | 11,243 → 530 | 22 → 0 | 35 → 0 |
| Open Plans, subscriptions request | 1 → 1 | 702 → 718 | 1 → 1 | 0 → 0 |
| Buy, including prices | 6 → 6 | 3,884 → 4,289 | 3 → 1 | 1 → 0 |
| Sleep, three members | 3 → 3 | 2,214 → 2,788 | 6 → 1 | 2 → 0 |
| Wake, three members | 3 → 3 | 2,218 → 2,796 | 8 → 1 | 4 → 0 |

Opening Plans makes one fresh subscriptions request and one separate price
request. The subscriptions request goes directly to the list because room for
upgrades can change without changing the revision. Changing and then cancelling
a plan while viewing Computers on all three computers after the quiet hour took
8 peer requests and 6,459 bytes, including two members refreshing expired prices.
The holder made two list reads. Waiting for deletion after export follows the
ordinary five-minute session check.

`handing_over_an_account_only_carries_current_rentals` counts both numbered,
encrypted frames including relay headers. Transferring just the session and
acknowledging it costs 483 bytes. With a checkout open for 123 seconds, a
two-digit main epoch and full-size IDs, keys and token, the costs are

| Computers invited on one checkout | With session and receipt | Purchase and receipt alone | Local enrollment file | File while awaiting receipt |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 569 B | 433 B | 209 B | 308 B |
| 1 | 687 B | 558 B | 489 B | 743 B |
| 10 | 1,303 B | 1,176 B | 3,047 B | 4,526 B |

Resolving a delivery with its original recipient after main moves again
costs 373 bytes for both frames. The `rental.places` capability adds 16 bytes
to a full peer announcement. Only a resumed activation with a different
invitation repeats the 43-character recovery commitment. The activating
case in `account-traffic.test.mjs` measured 427 bytes for the original
encrypted activation and 494 on resumption, including relay headers.
The rental installer's `waitsForActivation` field adds 26 bytes. A
forwarded rental offer including the one-place tag takes 386 bytes.
Only a 404 from the current main adds a compatibility request. With
the same tag and key the encrypted `POST code` retry measured 403 bytes
including the relay header. Neither request includes any purchase history.
The signed guest history adds 55 JSON bytes for the tag and 19 more
only for retirement before activation. The temporary installer recovery
adds 14 bytes. The existing rental read adds the `Kuvo-Rental-Cancel`
header (48 bytes in HTTP/1.1 with a 26-byte setup ID).
Resuming installation adds 14 bytes to a bind. The sealed activation
receipt is 234 bytes, adding 258 JSON bytes to the holder's `/joined`
and to a bootstrap answer only if the installer is still waiting.
Neither field is on resting heartbeats.

Adding 4,000 past purchases, guests and erasures changes none of the
transfer sizes. With 1,000 open checkouts a minute apart the two frames
total 21,726 bytes. When the holder is the main, cancelling a failed
guest's invitation is local. Otherwise `cancelling_a_rental_invitation_only_names_one_key`
measures 308 bytes to the main and 192 back. The request takes 318
bytes when a removed holder had the only record of the invitation.
Neither change adds traffic at rest.

A lost reply to an explicit account session read costs at most one repeat.
The test measured 243 bytes for the second request and 270 for its reply
and caps the pair at 750 bytes. Both attempts use one holder lookup in total.
An answered request, including a service refusal, adds no repeat.
Each forwarded `me` attempt also sends two markers to the requesting computer
through the relay. The relay echoes them in order, so a failure between them
belongs to that request. Each marker costs 27 payload bytes plus the 17-byte
relay header, or 88 bytes sent and 88 returned for the pair. These markers
add no traffic to another computer, to other account routes or at rest.

Quiet intervals last 66 seconds on both builds. The new debug session clock runs
55 times faster, covering an hour. The original debug installer tried a full
sweep every five seconds. These counts cover the observed intervals only.
The holder confirmed two erasures once each and needed no individual reads at restart.
In 21 seconds a beta 106 member still asked twice and received 907 bytes of
answers. Beta 105 received 909 bytes. Neither caused a service list read. The
betas do not label their outgoing account questions, so these are reply bytes only.

The digest adds 30 JSON bytes per full heartbeat, 90 for three members. With
compression the test heartbeat grew from 138 to 165 bytes, 81 extra across three
members. The unchanged heartbeat stayed at 126 bytes through `line.still`.
A change now costs
a hint and a round trip per member. The member needs the rows for standby and
routing work even when the app is closed. A sleeping member receives nothing.

### A sandbox's Settings pages, kept in the app

The app reads the pages of an awake sandbox that was never opened on this device once: its list of
sections, then Overview, Projects and Advanced. Between two real computers that was 7,089 bytes of
JSON (5,083 + 730 + 487 + 789), over the app's own connection to it. They stay on the device, so
later opens while it sleeps, restarts and further wakes ask nothing for them. A page that's read
because someone opens it is the read it always was. Nothing is sent at rest or to another computer.
Storage isn't read ahead: asking for it has the sandbox measure everything Kuvo takes there.
`settings_elsewhere.rs` holds the four files under 16,000 bytes.

### When a former main comes back

`handover.test.mjs` starts a single computer, changes a setting and restarts it.
It opens no relay connection and sends **0 bytes**, including lease requests.
With five enrolled computers, the following counts are for HTTP bodies in each
direction or for sealed mail including its 17-byte relay header, once per delivery.
They exclude HTTP headers, WebSocket framing and TLS.

| Five computers | Bytes sent / received | When |
| --- | ---: | --- |
| Holder signs a renewal with `termFloor` | 1,128 / 278 | Once to pass a competing turn after restoring an older relay record |
| Holder signs after a higher saved count arrives later | 1,110 / 278 | Once, if the ordinary connection renewal gets a refusal (25 / 9) |
| Ordinary connection renewal | 25 / 21 | Every 40 seconds with an unchanged grant and roster |
| Later main reclaims after all five followed it | 1,110 / 232 | One signed renewal after the restored grant expires and takeover is allowed |
| Same main confirms its roster | 1,110 / 264 | Next signed renewal, including the new connection pass in the reply |
| Returning Mac checks the expired grant | 415 / 222 | After the account service confirms erasure of the exact rental |
| Returning Mac claims that grant | 428 / 231 | Once on success, after expiry and the relay's grace period |

`lease-connection.test.ts` counts the signed requests and replies on the local relay.
A one-digit floor adds 14 bytes before encoding, 18 or 19 after. A successful
increase adds 14 bytes for `"raised":true`. A floor ignored by a 0.8.0 relay
waits for another grant or connection. On reconnect the next signed renewal
can carry it again. No extra timer runs. A 0.8.0 former main can keep retrying its
old renewal every two seconds until the holder renews. In one run it sent 22
requests of 1,111 bytes over 43 seconds. On a lower grant, newer computers
wait 2, 4, 8, 16, 32, 64, 128, 256 and then 300 seconds, shortened to the
takeover deadline. New grant announcements and reconnects prompt a fresh check.
The rental check itself is one account request after each refused handover
wake, outside the relay. For the same lapsed lease those attempts start two
minutes apart and double up to thirty minutes.

In `handover.test.mjs` all five computers had saved Lab's second turn.
The relay loaded Studio's first turn from the previous day. The four members
started before Lab. Counting through all five saving the third turn, the real
lease endpoint saw reads of 415 / 221 bytes before recovery and 415 / 232
afterwards. Lab's signed request took 1,059–1,110 / 232 bytes depending on
whether the connection was open. Each member received one sealed grant notice.
These samples include reads on startup and reconnection, and exclude unrelated
peer synchronization. The test caps lease bodies at 24,000 bytes in all.

| Versions on the five computers | Lease requests and replies | Four notices | Total bytes |
| --- | ---: | ---: | ---: |
| All updated | 8,967 | 1,070 | 10,037 |
| Only Lab updated | 10,360 | 1,075 | 11,435 |
| Only Lab on 0.8.0 | 7,746 | 1,010 | 8,756 |
| All on 0.8.0 | 9,018 | 948 | 9,966 |

If Lab stays away, each eligible member rechecks after a minute and signs
once if the relay still has the same expired grant (1,110 / 232 bytes).
With all four members competing, the lease bodies totalled 13,011 bytes
and the three notices 670. When Lab woke during that race, lease bodies
and notices together took 13,382 bytes with Lab's request first (0.8.0)
and 15,265 with a member's first. The relay granted just one turn in each case.
A member held back from offering doubles the delay between checks up to five
minutes. It checks sooner when the missing skills arrive or their two-minute
wait ends. If the signed request loses its reply, it checks again after two
seconds while the grant can still be used.

With all five online, 3,000 items and 2,000 comments, two mains returned with
the same setup number and lease term. In the run below the holder's signed
request was 1,130 bytes with the longer number reservation. The four others
each read the new grant once (415 / 232 bytes). The former main's setup
documents totalled 9,349 bytes, below the test's 16 KiB limit.

| Mail during that recovery | Former main | Holder | Other three together |
| --- | --- | --- | --- |
| Leadership certificate | 2 × 557 | 5 × 561 | 0 |
| Checkpoint documents | 1 × 943 | 10 × 2,391–2,987 | 0 |
| Request to the holder | 1 × 201 | 0 | 0 |
| Grant announcement | 0 | 4 × 224 | 0 |
| Inventory request / reply | 4 × 149 / 1 × 218 | 0 | 3 replies × 284 |
| Inventory | 10 × 229–273 | 5 × 247–248 | 26 × 208–274 |
| Availability / confirmation | 1 × 228 / 2 × 223–224 | 0 | 3 × 227–228 / 0 |
| Computers / phones | 3 × 925–926 / 3 × 384–385 | 9 × 924–925 / 10 × 383–384 | 9 × 924–925 / 14 × 384 |
| Signed settings / changes | 0 | 15 × 2,961–4,047 / 16 × 377–850 | 0 |

These counts include ordinary synchronization until the holder went quiet.
The former main answered a competing inventory and offered its checkpoint to
the holder alone. The holder offered two checkpoint documents and a certificate
to each peer. One peer asked again. A peer can discard the offer before seeing
the grant, so its first request gets an immediate answer. Further requests for
the same checkpoint wait at least one inventory interval (10 seconds) on that
connection. A different checkpoint can go at once.

### Measuring idle traffic

In the project session pack test, with 2,500 new files and 1,001 commits,
the second compressed pack was 293 bytes unchanged and 439 bytes for one
edit. A new ignore rule with one excluded file took 451 bytes. Its entry
stayed unchanged. A third computer received the difference and the
original comparison in 569 bytes. These are the payloads before the placement link frames. The test
keeps them below 1,024 and 2,048 bytes respectively. Neither the working
tree nor the index sends all its names again.

For 2,500 conversations the project part of the chooser is 967 bytes,
including the full count. A settings question is only shown if every
name fits. The project link tests count JSON payloads before framing. A disk probe
takes 17 bytes and its answer 110. Naming the selected source folder
takes 28 bytes and the reply offering a previously copied commit takes 198. A final offer for one conversation
with a 4 GB pack takes 433 bytes, its receipt 79. The home pointer
takes 112 bytes, a return probe 17. A return offer with the accepted
snapshot ID and 20 names out of 2,500 files left away takes 1,086 bytes.
An onward copy inherits that same ID. After Undo, its next return with one
new file keeps a 256 KiB recording out of the pack and stays below 1 KiB.
A new placement asks for a copy in 165 bytes, or 178 on retry after
cancellation. The offer takes 332 bytes,
admission 38, retirement 37, cancellation 36 and acknowledgement 4. Reuse names one
placement and commit. Approved settings travel once inside the conversation bundle. A sparse checkout with
2,500 protected paths and 30 edits names 20 of those edits in 242 bytes
including the count. Only the local base keeps all the protected names.
Chunks use the existing 46,000 byte project link. The folder has no
subscription. Only the selected computer gets a disk question and transfer.
Opening the chooser makes no project link requests.

Advertising `projects.tripCommits` adds 23 bytes to the feature list. Only a
peer that confirmed support gets the extra fields or a request. An
unchanged Git visit adds zero bytes. With 2,500 files, 1,001 commits
and one extra branch changing one file, the final offer grew by 31 bytes.
The `tripCommits` request was 304 JSON bytes and confirmation 80. The thin
pack was 248 bytes. Including the project link envelopes, the chunk
request and its base64 reply, the increase was 1,152 bytes before
relay framing.
`only_the_side_commit_travels_and_replays_until_confirmed` holds this under
1,400 bytes. Only the original computer gets the offer. A commit already
sent with the checkout needs no additional pack (476 bytes including
envelopes). A receipt just for staged changes adds 394 bytes including
envelopes and no pack. One location carried through a third computer adds 47 bytes
for a computer named Lab. A late acceptance after Try Again adds 43 JSON
bytes including its reply. Recovery runs on connection and the same proof
can be answered from the home refs without another chunk. After refusal the
visitor skips the same offer on reconnect during a growing pause.

The December 24, 2026 measurements point to processor time as the limit, since
24,000 idle connections in pairs would nearly fill the relay's one core.

Run the same plan on both builds. Match the number of computers, their histories and the time
connected. For a large setup use `--size real`. Compare CPU runs on the same host in turn.
Count both ends of a connection and say whether HTTP, WebSocket framing and TLS are included.
A quiet app and a view following another computer's conversation are different workloads.

In `relay/`, compare a signed lease renewal with a renewal on the open connection by
running this once with `renew` and once with `pass`.

    node --experimental-strip-types measure-fleet.mjs --computers 4000 --seconds 120 --nginx --only mix --mix '{"mail":2.15,"mailBytes":424,"renew":0.75}'

### What keeps it low

- **Alone, no connection.** A computer nobody else can write to closes it, and opens it for a code to
  add a computer, a removal somebody may not have heard of, or a message (`stay_connected`).
- **The relay's ping is enough.** Only after 45 seconds without anything does a computer send
  itself something (`relay.rs`). The system's own TCP probes find a cut connection as soon as before.
- **The lease rides on the main's connection.** A signed request only when what it says changes, or
  after a new connection. Otherwise a few bytes and their answer, which take the place of a ping
  (`relay/src/leases.ts`, `renewOnConnection`; `lease.rs`, `renew_on_connection`). The relay so knows
  which connection is a main computer's; before, it knew only the address its requests came from.
  Its 60 seconds count sleep too (`kuvo_os::clock`). Tests advance a clock. They don't
  measure an actual suspend on each system.
- **The main's word counts.** A member that hears `lease-changed` from its main doesn't read the
  lease from the relay for a minute. It never leads by that word (`lease.rs`, `vouch`).
- **What changed, never the whole.** Lists and the announcement go as changes. After a restart the two
  compare digests first (`setupListsCheck`), and the announcement goes as what changed since the one
  told last: both sides keep that one word for word (`setup_lists/word.rs`). While a computer still reads
  its own list, it announces the agents it told last. After an update the announcement goes whole, as
  calls held during a trial go by it. A change is cut at each field, and of a long text only
  the place that changed goes (`copy_delta.rs`). Of the bots and projects, only those that changed, and of
  a session that was there only its changed fields. What a starting computer hasn't read yet (its
  accounts, who's signed in) isn't said to be gone: before, all lists went whole for that after one
  restart in four, 11 KB each time with short lists.
- **A minute that says the same is a few bytes.** The minute's mail that says what the last one did only
  names that one (`relay/still.rs`).
- **A computer that comes back gets what it lacks.** What it asks for names what it has
  (`has`, in `setup_lists.rs`), so a list that is the same there only gets its new revision, and one that
  changed goes as the change. It asks once, and mail is packed from the first one. Before, the main's
  archive went whole, twice and unpacked, after each restart: 544 KB of the 634 KB a computer with 500
  archived conversations was sent. `computer-back.test.mjs` holds this.
- **What changes together goes together.** A turn that begins changes its session, its bot, what's
  at work and the announcement one after another. They wait a quarter of a second for each other and
  go as one message (`publish.rs`, `GATHERS`). A group chat's changes wait the same way (`news.rs`).
- Deleting a group chat sends the same `forget` message to each remote member. Only a session
  started for the chat gets its two names in that message. “Astra” and “Website launch” add 51 JSON
  bytes, even after 3,000 messages (`only_the_two_names_go_with_a_new_members_parting_until_it_arrives`).
  Nothing extra goes at rest.
- **A part that was cut off asks only after long.** A computer that comes back within half an hour goes on
  with its part of a group chat and asks nobody. After longer it asks once whether the part is still its
  own, and the leader's computer says once that it isn't: under 400 bytes each and an answer
  (`group_chats/peer.rs`). Nothing goes while a computer is away.
- **The Work Queue goes as what changed, once.** The main sends each change as the parts of the item
  that changed (`patch.rs`, `steps.rs`), and only to computers that are there. Its size is that
  change's own, whatever the item's history and however long the queue, and a save that changes nothing
  says nothing. Each change ends in a check of eight bytes made of the one before it: two computers
  with the same check have the same queue, so that check is all that's compared, in `activity` and
  after a reconnect. A computer that was away gets what it lacks out of the last 2,000 changes (4 MB)
  kept, and only behind those the whole queue in pages of 2.5 MB, however many. A page is never less
  than an item, so one of an item with 200 notes at their longest is up to 45 MB: that goes only to a
  computer with `line.long-lists`, and only where the item goes whole: in a whole
  queue, or as it's added or merged. `work-queue-traffic.test.mjs` holds these rules, and counts the whole queues sent: none for any change, turn, lost answer, restart or short
  absence.
- **An app's access names its computer** in 51 bytes a row, at most 64 rows, in the list of computers
  and in the list of apps. Both go only when one of them changes (`devices_tests.rs`).
- **A turn changes no item.** What shows as In progress or Needs you because a session works or asks is
  worked out on every computer from the session lists (`queue/turns.rs`). For that a list's row has to
  keep saying that its session is at work, and `waiting` what it asks since when: a turn's start or end
  costs about 460 bytes to each computer, for the lists and everything drawn from them. Before, each
  start and end was also two writes of every item the session was on, 5,900 bytes for a small one.
- **Why a bot works by itself goes with its turn's start.** It takes the last message's place in the bot's
  row (`lastReply`), which a start and an end send anyway, so
  only the difference in length counts: such a turn took two messages of 1,084 bytes together without it and
  1,080 with it. Its steps send nothing, and each computer waits two seconds by itself
  before showing it (`bots/still.rs`). `bots-why.test.mjs` holds this.
- **Mail about the Work Queue is packed** where that's shorter (`line.mail-packed`, `kuvo_wire::mail`).
- **Usage on demand.** It goes while somebody looks, once a day and once at rental drain
  (`usage-readings.md`). A reader sends its actual cursor. Each new page travels once.
  A completed drain with one new call has a 2,048-byte budget including offer, pull,
  packed reply and receipt. A drain at an unchanged cursor has a 1,280-byte budget
  and zero records. After 12,185 calls the sealed exchange took 1,399 bytes with one
  new call (183 + 283 + 751 + 182) and 980 bytes with none (the reply was 332).
  Set `KUVO_TEST_MEASURE_INSIGHTS=1` for that history in
  `a_new_computer_does_not_restart_a_streaming_sessions_history_on_the_main`.
  In `sleeping-sandbox.test.mjs` two residents exchanged 1,117 bytes for a first
  remote call with 12,000 local calls across 2,000 sessions. Reading Insights on
  standby sent no additional frames.
  The extra `sandbox.work` capability adds 15 bytes to a full feature list, once per revision.
- **Read marks on standby.** No traffic for a sleeping owner. Only the session ID and
  turn end travel on the next connection, up to 128 per request. With 2,000 sessions
  the sealed request and receipt took 521 bytes for one turn and 7,093 bytes for
  125 turns. The budget is 800 bytes plus 56 per selected turn
  (`a_read_receipt_only_needs_the_selected_turns_and_never_starts_a_guest`).
  The capability adds 21 bytes to a full announcement. Pending reads add no
  bytes to scheduled job checks. A transient failure retries only turns
  still pending on a connected guest.
- **One message keeps all that's followed on a computer**, every 30 seconds, and an agent's words go
  at most twice a second (`session_follow.rs`).
- **Files as bytes**, a quarter less than as text (`kuvo_wire::mail`).
- **Each mail's number is 21 bytes**, and no message of its own (`relay/door.rs`; a computer that lost its
  number while that was ahead of its clock is told it, at most every 30 seconds). Kept on disk, these numbers
  take about two writes a day for its own. For what it heard, the first number and each change
  between numbered and unnumbered mail schedule a save. After that, no writes at rest or while a quiet
  conversation is followed, and at most one in ten seconds while mail changes something. Two computers with an agent
  at work in a followed conversation wrote four times in 30 seconds together (December 26).
- Following a conversation's queue adds eight bytes (`?stops=1`) once when the app can return a
  command offer. Only a message waiting for commands gets a stop value. The wait ID adds 33
  bytes including the separator to each such action, independent of the transcript length.
- **A sign-in on another computer is told when there's news.** The app's ask is held for up to 20 seconds
  and answered once the sign-in says something else (`kuvo/sign-in/status?wait=20`). Before, the app asked each
  second. Where the app's
  own computer waits for the page's return (Codex), how that goes is news it has already: it says so
  at once itself. The ask is still held. A download's progress is never sent,
  only that there is one.
- **A rented computer asks for held messages when told**, and once a minute. One on an earlier
  version anywhere in the setup keeps it at every five seconds.
- **Reconnects are spread** over a few seconds, so a restarted relay isn't met by all at once.

`protocol/conformance/relay-targets.test.mjs` fails when a computer alone, two at rest or a followed
conversation say more than they may. Run it after changing what computers send each other (five
minutes, `npm ci` in `relay/` first; it's skipped without).

## Traffic by kind on three computers

Run `scripts/cargo-box.sh build -p kuvo-box` then
`KUVO_BOX_BIN=$PWD/box/target/debug/kuvo-box scripts/heavy.sh box node protocol/conformance/relay-traffic.mjs`.
The conformance relay has presence events enabled. Each native resident has 60 sessions
and a bot with its own conversation. The main has 300 queue items. After startup, the
harness checks all three can read the last item. No desktop or agent is active.

Idle covers three minutes. One covers 30 seconds including Lab's three seconds offline.
All covers 30 seconds from the relay dropping all sockets together. Each cell counts
outgoing encrypted frames/bytes across all three computers including 17 bytes per relay
header, by the resident's traffic counter. This includes sends to absent recipients.
It excludes control frames, self-addressed fences, HTTP leases and transport overhead.
Multipart copies count once per part. Heartbeat timing and reconnect order vary between runs.

Use the counts from this run. One extra heartbeat can change the totals in a short sample.
The harness drops connections while residents keep running. Test a process restart separately.
The saved base can survive a restart. If the bases disagree, expect a repair.

## Work Queue references in chat

`work-queue-traffic.test.mjs` measures the JSON body from Lab after it has taken
Studio’s 3,000 items. The text names #1 and #3000. These are answer bytes before
transport framing or compression. The app test
`a_second_text_about_the_same_items_sends_nothing` counts all queue requests,
including text parsing, as the next message grows and the first returns to view.

| Reading | Before (bytes) | With `work-queue.items` (bytes) |
|---|---:|---:|
| Two chips | 1,563,344 | 1,940 |
| Another message naming the same two | 1,563,344 plus parsing | 0 |

A new text asks only for numbers never read or last read over a minute ago.
Earlier chips of each number use that answer too. An older computer answers
the usual owner view at most once a minute per conversation. No chat opens
a Work Queue subscription.

The bot’s Work tab shows one count. Its computer builds the queue answer
locally, even for a caller on the relay. With 600 open and 2,400 done items
assigned to the bot, `a_short_bot_page_counts_instead_of_building_every_item`
measured these averages over three reads in one Mac debug run, including
dispatch, encoding and parsing. The test checks row and byte limits. Times
vary with machine load.

| Internal read | Rows built | JSON bytes | Time per read |
|---|---:|---:|---:|
| Whole view used by older apps | 3,000 | 1,549,487 | 274 ms |
| Short page with `rows=0` | 0 | 1,847 | 17 ms |

## Work Queue edits and recovery

`work-queue-traffic.test.mjs` counts packed relay frames with 3,000 items, 2,000 comments
on the edited item, two online copies and one offline. The item starts with a
4,000-character description and offline history enabled. The first priority edit
establishes its base snapshot. A local change sends two steps and gets one acknowledgement.
A change on a member sends a request, a reply with the step and one step to the other
online member. The offline computer gets nothing until it returns.

| Action | Bytes before compact steps | Bytes per frame now | Total now |
|---|---:|---:|---:|
| Idle, read, unchanged status or repeated operation | 0 | none | 0 |
| Status | 1,105 | 289 + 284 + 156 | 729 |
| Description of 1,500 characters | 2,942 | 1,263 + 1,259 + 157 | 2,679 |
| One word in it | 940 | 306 + 300 + 158 | 764 |
| Comment of 600 characters | 26,855 | 763 + 759 + 157 | 1,679 |
| Status requested by a member | 27,125 | 268 + 315 + 360 | 943 |

Frame sizes vary slightly with packing. The status operation also changes the display
order and completion date. All three stamps share one clock on the wire. The receiver
computes the value checks and the offline snapshot. With ten items and no comments
the status change went from 6,388 to 730 bytes. The old patch could send more for
a small history because a large snapshot can push its predecessor out of the history
window. Without offline history the earlier measurements were 645 bytes on beta 104
and 917 with individual stamps. A turn alone sends no Work Queue messages.

Starting offline history on a previously untracked item also reuses the text the
recipient already holds. With a 4,800-character description and an existing comment,
the first checked step fell from 5,195 to 145 JSON bytes before packing. The
expanded step remains available to beta 104.

An ordinary deletion step includes an extra 29 bytes of JSON for a 13-digit date and
the item's short check. A peer that understands recovery includes a deletion check in
the existing `ask` or `copyState`. The extra JSON costs 13 bytes with no deletions, or
25 plus the decimal digits in the count. Matching checks need no further messages.
On takeover one `copyState` per reachable holder took 180–183 bytes. An `ask` took
163–164 bytes with no deletions and 177–179 with one. Recovering that one missing deletion
among 2,002 items took two `copyDeletes` frames, 172–176 bytes for the shorter list's
check and 185–188 for the missing ID and date. A positive answer adds 15 JSON bytes
(`,"deleted":true`) to the check, step answer or final page. The ordinary copy and
takeover pages already name their check, so binding them to it adds no bytes.
When two branches delete different items they compare short keys (11 characters each)
before requesting the missing pairs.

When the first 185-byte answer was lost, the member kept the deletion through a
483-byte whole copy and recomputed its own check. The retry used a 178-byte ask,
a 174-byte prefix and a 187-byte answer. The main then sent a 209-byte removal
step. The changed check did not trigger another copy during the receipt exchange.

A restored main on beta 104 can't be told of a deletion. Its member holds the item as the main
has it, so its check matches and the whole queue comes once. Before, the member left the item
out, and the whole queue came again every 30 to 40 seconds and with each change. A main counts as
able to compare deletions once it did on this connection: what it announced before can be of a
newer release it went back from, and going by that cost a second whole queue. The member
asks once more with its deletion check as soon as that main can compare them, also where the
update was so quick that the connection never seemed to end. A deletion made in another setup
counts for nothing here, so it can't cause a difference either.

With 150,000 missing entries, each of `rows`, `keys` and `want` needs ten pages.
The largest page of 16,384 entries, with a three-byte setup ID and 13-digit times,
takes 704,552, 229,462 and 229,416 JSON bytes respectively before packing. The two
key bounds let a receiver compare one interval without inferring anything about another.

An attachment follows the main, at most once to each computer and one part of 256 KB at a time
(`queue/bringing.rs`), over the relay: computers have no other line to each other. Ten seconds after a
change of main the new one asks each connected computer once for the files of open items it hasn't
got: a request of about 310 bytes for each part, a short answer from one that hasn't got it, and the
file, 1.03 times its size where it doesn't pack. Measured by the
scenario "the files of open items follow the main once…": 100,000 bytes on an open item took 103,185
in all, the role back and there again nothing, and 5,000,000 bytes at a removal 5,132,667.
Nothing goes where it has them all, so not as the role goes back and forth, nor at a start. A file
cut off goes on where it stopped (after a restart of the one that brings it, that file from its start).
Files of Done and Canceled items go as someone opens one on the main, or before the only computer that
has them is removed. A member's opening asks the main each time, as before, and another only where the
main hasn't got it. Taking away the files of an item deleted for good, or one taken off an item, sends
nothing: the change was said already.

When the restored main had lost its steps, it first supplied the usual copy to
establish a common base. Returning a title from beta 104 then took one 315–317 byte
`copyMerge` and a 308–311 byte step. Acknowledging it cost 156 bytes. Only missing items
and returns to a main without `work-queue.recovery` need the old whole row.
For a missing item with 30,000 characters, delaying delivery by 12 seconds used
one 19,798-byte page, two 162-byte checks and a 157-byte acknowledgement.
Previously a second page went after 10 seconds. Dropping
the page altogether caused three 162-byte checks in this run and one replacement
page after the main answered. Nothing repeats once the main has the item.

## A new main

A checkpoint carries the signed lists that named an added computer: about 1 KB for one of two computers,
0.3 KB more for each further one, 32 KB at most, and only as part of a checkpoint that's sent anyway. A
computer that can't place a later main isn't sent that checkpoint with each of its heartbeats: 13 times
on the first day, 3 a day after that, and again when it starts or connects again (`tip_again` in `kuvo_setup/src/actor/replication.rs`, held by its test).

What the new main never heard of, because it took over from an older copy, it's asked for by each computer that
knows it: about 0.3 KB for a removed computer, 0.2 KB for a removed phone and 0.1 KB for each further one
(`removal/untold.rs`, held by its test), once as a rule and less and less often where it isn't taken. Any
other setting goes as a change of it made there now: its field, or for labels and subagents their list, as those are always
sent. Where it knows everything, which is always so but for that, nothing goes.

## A computer removed while it's off

Bodies of the requests, without what HTTPS puts around each (about 250 bytes up and 180 down). Debug boxes over the
conformance relay, December 26.

| | Sends |
|---|---|
| The computer that removes it, alone from then on | a renewal (0.6 KB), the removal (2.1 KB), five messages for it (1.9 KB); then nothing, and no connection after two minutes |
| The same, while the other stays off or comes back | nothing |
| The removed one as it's back | its question who leads (0.4 KB), what was left for it (0.4 KB; 2 KB come down), that it's done (0.4 KB) |
| The first again, as somebody opens the computers list | what they said (0.4 KB, once a minute at most), and that it can go (0.4 KB); then nothing |

The renewal goes before the removal is answered, in the place of the one that went right after it. Where the relay
has it only after the removed one took over, the main that removed it sends that one the removal itself (2.1 KB),
at growing intervals, until it lets go.
The renewal names who was removed (61 bytes each, the latest 64 at most: 4 KB), only with a list that changed.
The removal is up to 8 KB where signed lists have to lead to that main. The relay writes to its disk three
times for all that: the removal, that it's done, and that both are gone. "A lost main computer is erased as it comes back" in
`protocol/conformance/handover-removed.test.mjs` and `handover-removed-earlier.test.mjs` hold these. A computer the relay doesn't know any more asks about ten times
in a quarter of an hour and then no more, until it's connected anew; before, it asked 30 times a minute for as
long as it ran.

## New Bot

Free text goes once in the chat. In the creation request it contributes only `firstWords`,
a provisional name or an empty string when a name was supplied. The New Bot test
`return_makes_a_bot_that_names_itself_opens_its_chat_and_starts_it` measures 33 JSON
bytes for “Every Monday at 9” including the key and separator, down from 80 for the same
message as a job. An empty name hint takes 16 bytes. The field is independent of list size
or chat history. Job reminders never go over a peer link.

## A requested bot on another computer

`kuvo_peers::calls::tests::requested_bot_mail_cost` budgets the four mail envelopes of a
successful request on the first try. The example uses 5,000 bot rows, 10,000 earlier messages
and a 226-byte job. Creation also names the project and model and sets one weekday wake-up.
The first four counts are encoded JSON bytes before compression and link framing. The last
column includes compression and link headers, with limits of 1,200 and 1,050 bytes respectively.

| Change | Request | Answer | Two acknowledgements | Total JSON | Four packed frames |
|---|---:|---:|---:|---:|---:|
| Create Scout | 735 | 336 | 194 | 1,265 | 1,090 |
| Replace the job | 574 | 264 | 194 | 1,032 | 970 |

The conversation sends the input once, to the owner alone. The owner resolves the plan
and keeps the previous job. A lost answer can be looked up by id. There is no periodic
traffic. These figures exclude retries and ordinary bot activity and list updates.

`kuvo_peers::calls::tests::bot_look_mail_cost` changes Scout from graphite to white with 5,000 bots
and 10,000 earlier messages. The request is 323 JSON bytes, the answer with both looks
for Undo is 659 and the acknowledgements are 96 and 98, or 1,176 bytes in all. A sleeping
sandbox gets no wake request. The scoped edit delivered when it returns is 444 JSON bytes,
including the look the owner must still have. Counts exclude list updates and retries.

## A question for the agent that started a session

An ask here costs no relay mail when the starter is here. With a starter elsewhere,
`kuvo_peers::outbox::tests::ask_turn_mail_cost` counts encoded mail envelopes for a
two-choice question, 2,000 other sessions and 10,000 lines of history. The count
precedes compression and link framing. It excludes retries, setup announcements,
ordinary list changes and any tool call the agent makes.

| One delivery | News | Receipt for the turn | Delivery acknowledgements | Total |
|---|---:|---:|---:|---:|
| Before, 170-character ask ID | 595 | 0 | 96 | 2 messages, 691 bytes |
| Now, 8-character ask ID | 476 | 231 | 192 | 4 messages, 899 bytes |

The starter's computer returns only the letter ID and the outcome. A blocked turn
costs two more bytes. A turn that leaves the question open gets one more delivery,
at most 8 messages and 1,798 bytes for two completed turns. With several questions
in one letter the turn gets one receipt. An older starter gets ordinary news without
the return address and sends no turn receipt. At rest both versions send 0 messages
and 0 bytes for asks.

## Project questions

An open conversation follows one folder on its computer. Permissions follows the saved choices on
each reachable computer while open. Each answer is one POST with the digests shown. Neither stream
includes conversation history. Nothing is sent to a closed view. The tests in
`kuvo-box/src/serve/agents/project_starts` count JSON bytes with the newline, before relay framing.

| Stream | First line | One edit | Unchanged |
|---|---:|---:|---:|
| Conversation, 200 entries | 50,469 | 484 | 0 |
| Permissions, 2,000 saved choices | 350,023 | 198 | 0 |

## A Mac permission in a conversation

The Helper is checked on the Mac that runs the conversation. No permission message or byte
travels at rest, before or after this change. An open card uses the existing asks stream
and notice. An unchanged check sends nothing. Other agents waiting on that switch share the card.

`protocol/conformance/mac-asks.test.mjs` counts the encrypted desktop requests and replies,
including relay envelopes, on a paired link with 3,000 earlier messages. Reading an empty
list before or after costs 448 B. Reading the card, opening Settings, reading the waiting
card, choosing Not Now and reading the empty list cost 1,229, 494, 1,321, 496 and 448 B
respectively. That is 20 frames and 3,988 B in five ordinary ask exchanges. The test caps
them at 4,150 B. No new route, subscription or exchange is needed.

## The Vault's list

Two computers, what both sent together (debug boxes over the conformance relay, December 26). Before,
the whole list went with every change, within one document that filled up at 394 logins.

| | Before | A row per login |
|---|---:|---:|
| One added | 7 messages, 3.9 KB | 4 to 5, 2.9 to 3.3 KB |
| One permission | | 2, 1.6 KB |
| One removed | | 2, 1.5 KB |
| Import of 300 | 1.18 MB | 13, 199 KB |
| Import of 5,000 | 1.72 MB for the 393 that went in | 147, 3.31 MB |
| A computer joins, 300 on it | 1.46 MB, with 177 of them there | 152, 343 KB, all of joining |
| At rest | none | none |

A change is its row, sealed with its password, and the signed line of what the list comes to. A computer
that was away gets the rows changed since, and the whole list only where a removal it missed isn't kept
any more (the last 1,000 are, and every one for 90 days). "With thousands of logins and a long history" in
`protocol/conformance/vault-list.test.mjs` holds these with 3,000 logins and 100 removals.

A main put back from a backup is told once by each member what it signed since, as the setup's document it
had last (`setup-shared`, up to a few hundred KB; without passwords or the list's rows). With 300 logins and
five changes to take back, that and the start of the main came to 62 messages and 110 KB, and to nothing
after it. It's told again only as long as it says older things: after 30 seconds, 1, 2 minutes and so on
up to 2 hours. "A main put back from a backup" in the same file holds that.

## An open conversation on another computer

`pictures_of_a_chat_travel_once_at_chat_size` opens a conversation with 2,000 earlier
messages on a pair of local boxes. Eight synthetic 2000 × 1200 JPEGs of about 1.12 MB
each cost 8,947,383 bytes of successful file answers each time on the old route.
With `file.pictures` the first look takes 3,450,461 bytes for 1120 × 672 pictures.
Reopening, reading the rows again after releasing their pixels and restarting the client
each take zero picture bytes. Opening one original takes 1,118,553 bytes once. The test
checks the body counts separately from the relay traffic, which includes the eight checks,
framing and any concurrent setup messages. One run measured these relay totals in bytes.

| During the eight reads | Previous owner | With file.pictures |
| --- | ---: | ---: |
| First look | 8,967,451 | 3,458,861 |
| Reopen | 8,967,679 | 4,056 |
| Scroll back | 8,967,679 | 4,056 |
| Restart | 8,967,451 | 4,038 |

The owner checks the open file by content even if its size and modification time stayed
the same. A changed or missing file gets the current answer. The reader keeps up to 128
copies or 128 MiB per remote computer, whichever comes first, evicting oldest writes first.
An older peer can still ask for or return the original on each read.

The ordinary setup sweep doesn't include the app's own paired connection. WorkBars followed
the whole Activity page there, even behind another page. Each row's next minute could send
all 60 rows. With their end times staggered about a second apart, 61 clock changes sent
1,578,512 bytes in 60.06 seconds under `session`. Two readers cost 51,500 bytes per tick.
These are reproductions on the conformance relay. A production `session` total alone doesn't
identify which route was open.

The Rust client shares each section on the line to that computer. It draws ages locally from
the box's times. A field change applies to the raw page independently of the ages drawn.
After three seconds out of view the conversation releases its subscriptions, retaining its
place and the pages it can resume. A visible window keeps following even without focus.
Setup lists, notifications and waiting counts have their own subscriptions.

| Change | Before, bytes | Now, bytes |
| --- | ---: | ---: |
| One title among 6 finished sessions | 2,816 | 250 |
| One title among 60 | 25,709 | 251 |
| A clock tick among 6 | 2,857 | 0 |
| A clock tick among 60 | 25,750 | 0 |

The two-computer scenarios in `gpui/kuvo_box/tests/two_computers/traffic.rs` count the
paired connection in both directions. The 60-row minute keeps four agents at work on B,
A's setup lists and usage open, and adds a second reader. The line test in
`gpui/kuvo_box/tests/line.rs` also removes, moves, renames and adds rows among 2,000
subagents in one 223-byte JSON update, then skips a revision and repairs only that section.

In 60.50 seconds there were 61 local ticks and **0 bytes of Activity data**. The paired
connection carried 8,783 bytes total, including probes and heartbeats. Reopening after
a title changed cost 1,324 bytes including subscription changes.

The workspace checks the layout as well as window visibility. When Settings
replaces a conversation, its side panel stops following too. When a narrow
panel covers the conversation, only the panel stays live. A side chat list
interrupted before its first answer still restores its tabs on return.

When a line drops, the reader asks from the revision it last applied. On an expired
line with the page unchanged, both 6 and 60 rows took **107 bytes** of line data
to confirm the revision. No page crossed. On a line that can still replay missed
events, the new revision hint leaves the existing subscription running.

### While a conversation is visible

The same two-computer tests start with 36 or 360 earlier turns. They count the
bytes B sent through the relay between A displaying the previous update and A
displaying the next one. These intervals can also include unrelated traffic.
“Via A” means A's resident follows the session on B. “Direct” means the app
uses its paired connection to B.

| Change | Before, bytes | Now, bytes |
| --- | ---: | ---: |
| Start a command after 12 commands and 2,146 bytes of prose, via A | 2,374 | 1,273 |
| Start a command after 120 and 21,386 bytes, via A | 13,736 | 1,307 |
| Five more bytes of output after 2,968, via A | 413 | 362 |
| Five more after 29,681, via A | 17,339 | 867 |
| Five more after 2,968, direct | 3,322 | 429 |
| Five more after 29,681, direct | 30,036 | 431 |
| End the turn after 12 commands, via A | 125,043 | 5,681 |
| End the turn after 120 commands, via A | 932,274 | 8,863 |

The box uses the same tool labels as on the page. A reader that asks for appends
checks the input, output prefix and finished text against what it has. A missed
change or a failed check asks for that page. Completing the 29,686-byte output
took 1,159 bytes via A and 1,472 direct, including the labels. The test checks
the completed tool against B's page and limits each append and completion to
2,500 bytes. Older readers continue to receive full events.

The first 12 and 120 commands took 109,827 and 1,051,884 bytes. The next result
added 7,722 and 7,731 bytes of new text and cost 5,144 and 5,265 bytes via A.

`agents-session-reads.test.mjs` follows four agents on one computer. The other
three replies of 16,000 bytes each produced 106,614 bytes of JSON events on the
unfiltered feed, zero on the selected conversation and zero in the model picker.
Those are event sizes before relay framing. `follow-apart.test.mjs` checks an
older reader and an older owner separately.

### When the turn ends

The two-computer `traffic::finishing_*` tests use scripted agents through
their respective adapters, with about 2.3 KB of new text and 7.7 KB of
output per command. A receives the result events and draws the commands
before B is allowed to finish. These are bytes sent by B from then until A
shows the final page, including the idle mark. The tests compare its rows
with B's own page and require under 32,000 bytes at every size. The left
number in each pair is from the build before turn-end reuse.

| Agent | Path | 1 command | 20 commands | 120 commands |
| --- | --- | ---: | ---: | ---: |
| Claude Code | Via A | 11,197 → 4,378 | 125,151 → 5,042 | 600,758 → 8,463 |
| Claude Code | Direct | 14,776 → 4,520 | 220,332 → 5,256 | 1,064,038 → 8,955 |
| Codex | Via A | 13,957 → 5,091 | 191,666 → 5,396 | 921,301 → 8,580 |
| Codex | Direct | 23,653 → 4,922 | 373,574 → 5,397 | 1,815,387 → 9,671 |
| OpenCode | Via A | 9,706 → 4,117 | 124,315 → 4,464 | 598,464 → 7,696 |
| OpenCode | Direct | 14,578 → 4,300 | 218,454 → 4,776 | 1,058,365 → 7,864 |

The last page read can predate an entire turn. The app and the nearest box
now each name the text and tool blocks they already received as events.
The owner supplies the final IDs, times, outcome, summary and other marks.
An unchanged tool can be one reference. A tool with a corrected label can
still reuse its long input and output. A reader checks the reconstructed page
against the owner's digest before drawing or keeping it. A failed check
requests that page again. The saved conversation stays the same.

The optional `heard` parameter takes at most 3,840 bytes in the request
(360 names). The reader uses up to 8 MiB of candidates for the next read.
Anything outside those limits travels normally. Between boxes the existing
stream compresses the remaining marks. A direct app read can take those
marks compressed when that saves bytes.

### While commands are running

The 120 commands in each script introduce 284,901 bytes of reply text,
730 of commands and 925,696 of output, or 1,211,327 bytes in all. The
output arrives with the result in these scripts. The separate running
command test above measures output arriving a word at a time.

Before the fix, a quiet Codex run through A took 1,050,659 bytes up to
the last result. We matched event types to sealed relay payloads by
subscription and sequence. When the sender combined a text delta with
another event, the text line below includes both.

| What B sent | Bytes | Mean per command, rounded |
| --- | ---: | ---: |
| Step and text starts | 67,066 | 559 |
| Text, including its final check | 223,009 | 1,858 |
| Tool input start and call | 74,504 | 621 |
| Progress before the result | 0 | 0 |
| Result with output | 587,531 | 4,896 |
| Step ends before the last result | 32,488 | 271 |
| Separate background updates | 60,076 | 501 |
| Initial location and message reads | 2,765 | 23 |
| Delivery, activity and remaining traffic | 3,220 | 27 |

Under load the same Codex stream reached 2,284,227 bytes. The sender
looked for each tool in the latest three rows. When a fast writer had
already moved on, the reader fetched a page to recover one label.
The sender now reads the named row by ID. If it can't read the row in
time, it uses the tool name and state from the events to label just that
tool. A missing start or failed check still lets the reader repair its page.

These counts use the same scripts after the fix. The quiet test runs one
pair at a time. Under load, three independent pairs run concurrently. Each column
counts B's relay payloads in bytes. The direct app connection carries JSON
events without the compression used between the two residents.

| 120 commands | Path | Quiet stream | Quiet end | Stream under load | End under load |
| --- | --- | ---: | ---: | ---: | ---: |
| Claude Code | Via A | 1,054,262 | 8,405 | 1,056,309 | 8,411 |
| Claude Code | Direct | 1,744,699 | 9,640 | 1,742,419 | 9,006 |
| Codex | Via A | 1,054,950 | 8,570 | 1,052,213 | 8,452 |
| Codex | Direct | 1,703,482 | 9,707 | 1,635,720 | 12,657 |
| OpenCode | Via A | 1,050,134 | 9,068 | 1,048,176 | 8,418 |
| OpenCode | Direct | 1,693,039 | 7,933 | 1,694,415 | 9,094 |

At 1, 20 and 120 commands, the tests require every call and result to
carry its tool. They allow 12,000 bytes for the turn plus 9,800 per
command via A or 15,500 direct, with the separate limit above for the
end. The engine test asks for the second command after the source has
118 newer commands and checks both the start and the result against that step.

The measurements above include `session.background.updated`, which the
transcript ignored. A conversation following `changes=append` now skips
those notices. In the same quiet Codex run with 120 commands, streaming
fell from 1,054,950 to 986,593 bytes via A and from 1,703,482 to 1,635,509
directly. The turn ends took 8,595 and 9,707 bytes respectively.

In `agents-session-reads.test.mjs`, one command sent two background notices
to the append transcript before the change and none after. Ordinary
subscriptions still received notices, Activity listed and cleared the
command, and `session.activity.updated` still supplied the bot's running line.

### Two readers and a disconnect at the last result

We repeated the 120-command Codex turn via A before and after the settings
change below. These conversation paths stayed unchanged. Each cell shows
B's bytes while streaming and at the end. Every reader's final page matched
the owner's.

| Readers on A | Before | After |
| --- | ---: | ---: |
| One | 986,023 / 9,236 | 989,300 / 8,445 |
| Two on the same client | 1,975,657 / 930,196 | 1,979,649 / 928,887 |
| Two on separate clients | 1,973,649 / 928,743 | 1,976,871 / 927,351 |
| One disconnected from the last result until idle | 986,515 / 926,935 | 988,458 / 926,884 |

The app reuses its open conversation. A side chat has its own session,
and an agent reading another conversation asks once. In 134 app tests
covering navigation, panels and bots, none of 37 transcript subscriptions
duplicated a route already active on its line. The only gap was a restart
while idle. All 18 scripted turns finished without a gap. These counts
come from isolated tests. Forcing two subscriptions doubles the stream,
and only the first reader can reuse the finished words. Disconnecting
before completion also leaves the next read without those words.

### Starting a computer

A lease renewal could repeat three signed documents just sent on the same
connection, before the member reported what it held. In five concurrent
test starts, matching the sender, recipient and complete signed envelope
identified duplicates of 1,111, 469 and 1,139 bytes, 2,719 extra bytes in
an affected start. The first two 1,111-byte frames carried different
documents. After the change there were no duplicate documents in five
starts. A successful write suppresses only the same signed copy for that
member until a fresh inventory, reconnection or ten seconds, whichever
comes first. The socket test checks both the quiet renewal and immediate
repair when the member reports missing copies.

## A settings change while the main computer sleeps

In `kuvo_setup`, `one_pending_edit_sends_nothing_in_an_hour_away` queues
one usage notice change and advances the member's clock by an hour.
It counts only encrypted edit frames at the local relay, including the
destination and frame headers. The totals exclude presence traffic.

| One pending edit, one hour away | Mails | Bytes |
| --- | ---: | ---: |
| Every five seconds | 720 | 318,240 |
| Checking reach before sending | 0 | 0 |

The member keeps its next attempt even while the main is away. If it
has yet to hear whether the main is there, it tries after five seconds
and doubles the pause up to five minutes. Hearing the main or reconnecting
wakes the outbox immediately. A new change starts again at five seconds.
`the_returning_main_gets_the_saved_edit_before_the_timer` checks that
the main accepts the original operation on return. The edit and receipt
formats are unchanged.

## Saving settings in quick succession

The main used to send two changes against the same signed copy. Once
the first arrived, the second no longer applied. The first receipt and
the request for repair could each trigger a full copy.

The main now keeps one pending change per member that reports changes
promptly. When that member reports its copy, the main compares it with
the old bytes and the result of the pending change. It sends whatever
still differs from the latest saved settings. An unrecognised copy still
gets a full repair. The receiver checks the signed document as before.

These are bytes sent by the main through the local test relay. The
synthetic choices and their history grew to 21.4 KB. All ten consecutive
pairs triggered full copies before the change and none did afterwards.

| Two saves | Before | After |
| --- | ---: | ---: |
| Spaced apart | 1,444 | 1,430 |
| Back to back, median of ten | 9,721 | 1,213 |
| With the first receipt held, two runs | 12,086 / 12,517 | 1,209 / 1,200 |
| With 2,000 unchanged rows and the first receipt held | 31,021 | 1,214 |

The last row is in `setup-choices.test.mjs`. It compares the pair with a
single edit on the same connection, checks both choices and the untouched
list in the member's signed copy, then drops a change and reconnects.

## Command output in a conversation

The sender's `session` counter includes every answer on the paired app connection.
The ordinary conversation on a different computer follows its nearest resident
(`sessionFollow`). Activity has its own subscription. A total for the paired connection
cannot by itself identify the listener. A model picker on beta 104 could hear every
conversation. Beta 105 limits that subscription to model events. In a separate replay
with only that listener and Activity on the remote app, 97,027,086 bytes became 3,013
in a minute. The Activity clock measurements above are independent, too.

In `two_computers/traffic.rs`, a scripted command adds one 15-byte line every 20 ms
to an already full 30,000-character tail. The paired client watches the conversation
and Activity. The bot already has 100,000 messages totalling about 240 MB. These are
the owner's bytes for 3,000 updates, from the start of printing through completion.
The relay column includes other mail. The two topic columns measure the line before
transport framing.

| Owner and reader | Seconds | Relay bytes | Conversation bytes | Activity bytes |
| --- | ---: | ---: | ---: | ---: |
| Beta 104 owner | 60.37 | 97,078,383 | 96,943,348 | 909 |
| Beta 105 owner | 60.20 | 97,069,032 | 96,935,621 | 405 |
| Both understand folded commands | 60.42 | 7,128 | 2,287 | 405 |

The old append was valid only while the whole prefix still matched. After 29,681 bytes
five more cost 431 bytes direct. After 30,000 they cost 30,350 direct or 18,028 through
the nearest computer. It only takes one busy command to reach that point, even in a
new conversation. With `outputs=folded`, a command sends its label, the first indication
that there's output and its end. Opening it reads one tail (32,115 bytes with 2,000 escaped
line ends). Another 100 lines took 3,327 bytes in nine updates over two seconds. The
test checks the resulting words, the cadence, closure and reopening after completion.

## What replies cost by route

The same answer counter covers dispatched remote requests, socket messages,
line topics (including replay) and the owner's replies to another resident's
conversation reads. Measure after dropping unneeded fields and substituting row
references, before compression, encryption and transport headers. A stream has
a budget per update. Ordinary responses accumulate across body frames. A line
topic is charged once, when sent, under the pattern that actually handled it.
Greetings, heartbeats and gaps belong to `kuvo/line`.

A busy minute includes fields such as
`answer.kuvo/agents/api/event.conversation=2/2287`. The first number counts
frames, the second bytes. The fixed event labels distinguish conversation,
models, step output and unfiltered events. Only the route pattern or a fixed
label can reach this log. No peer, session, query, command or result is recorded.
For an undeclared or oversized answer the release also writes
`Relay answer <route> bytes=<size>` at most once per route in 60 seconds and
continues sending. A debug build fails every violation. The two-computer
fixture treats a violation on a writer task as a
test failure. A unit test checks every generated route even if it isn't called.

The inventory is the `relayBytes` field of each of the 592 method/path entries
in [route-docs.json](../../box/crates/kuvo_protocol/schema/route-docs.json).
Handwritten routes give the same declaration in their Rust `Route`. The engine
and terminal mounts are in `kuvo_server/src/answers.rs`. These ceilings are
diagnostics. They don't imply a measurement of every possible payload.

| Generated routes | Bytes per answer | Basis |
| ---: | ---: | --- |
| 1 | 4,096 | Line control, one small JSON envelope |
| 163 | 32,768 | An action receipt with up to eight 4 KiB sections |
| 291 | 409,600 | A page of 100 rows at 4 KiB each |
| 92 | 2,048,000 | An initial inventory of 2,000 one-KiB summaries |
| 19 | 475,136 | A Work Queue page plus 64 KiB for counts, filters and owners |
| 10 | 4,194,304 | A requested preview or diff within a 4 MiB read buffer |
| 3 | 12,409,600 | 100 legacy rows with 30,000 four-byte characters and 4 KiB each |
| 3 | 184,096 | One 30,000-character result escaped to JSON plus 4 KiB |
| 3 | 249,856 | Activity, two lots of 60 two-KiB rows plus 4 KiB |
| 2 | 272,768 | A legacy event with two 30,000-character copies and a 32 KiB envelope |
| 5 | file | A requested file, library file, artifact version, queue attachment or rental export |

### An hour at the window

`an_hour_reading_a_large_remote_bot_counts_each_route` replays an hour's actions,
skipping the gaps between them. Two real residents have a bot with 100,000
messages (240 MB), 60 earlier jobs, 2,000 other sessions and 2,000 Work Queue
items. The client uses its nearest box for pages and its paired connection for
Activity and individual steps. A scripted turn gives 60 progress lines. The
separate one-minute tests keep real time. No real relay or agent account is needed.

| Action | Owner's relay bytes in one run | Main answer before framing, bytes |
| --- | ---: | ---: |
| Open | 33,556 | Messages 47,888 and Activity 23,114 |
| Scroll back | 11,104 | Messages 48,680 |
| Open a completed step | 2,036 | Step 1,756 |
| Find the single match | 1,895 | Search 262 |
| Jump to it | 5,038 | Messages 23,946 |
| Switch chats | 1,386 | Messages 57 |
| Insights | 3,078 | Local summary, other traffic in flight |
| Work Queue | 0 | Local copy |
| Restore the app connection | 10,348 | Info 7,526 |
| Restart the relay connection | 11,449 | Info 7,526 |
| Send, follow work and finish | 20,689 | Events 45,700 and final page 349 |

Small asynchronous messages can fall on either side of a boundary. Route
limits span the run. Three distinct 100-row screens have 4 KiB per projected
row plus 64 KiB for the last turn. The output allowance is one 30,000-character
tail plus 512 bytes. Activity may resume its 60-row page once. Each short
progress line has 1 KiB including its event and 16 KiB together for the turn
boundaries. Location, presence and receipts each have 16 small 4 KiB answers.

### Other large replies

Separate requests in the same fixture measure the following exposures.

- A request for all 100,000 rows returned 500 folded rows in 241,487 bytes
  and the next 500 in 241,683 bytes, with no overlap. The body budget can
  end a page sooner. A row remains indivisible. Older readers still receive
  full command results, so one exceptionally large row can exceed the budget.
- The direct session list was 394,247 bytes. Clients need a first inventory
  to merge lists and can use revisions after it. The active-session list
  and running work list were 11 and 15 bytes with no work running.
- A direct 100-row Work Queue page took 52,019 bytes. Asking for all
  2,000 rows in the legacy view would take 1,009,698 bytes, measured at
  the owner. Older readers without cursors expect the whole list. The
  desktop uses a local shared copy and explicitly requests rows.
- The direct Insights summary took 1,460 bytes. Peer usage mail has its
  own counters and cursor. It doesn't pass through the paired connection.
- The separate Process tab can still read a changed 24,000-byte tail once
  per second, up to 1,440,000 raw bytes per minute before escaping. It is
  requested only for the selected process. The command-step protocol
  doesn't change the background process reader.
- A large queue item's notes, repository file lists, diffs, previews and
  engine responses depend on data outside the message count. The fixture
  has no large repository or attachments. Their declarations catch large
  answers without truncating an older reader's data.

### Sign-in choices

The existing `models.told` catalog keeps the picker's order within each provider.
The default account comes first, then any additional models in account ID order.
Changing the order of replies leaves the catalog and its fingerprint unchanged.
The newest catalog for a provider decides what's offered, even if every model is
hidden or retiring. Older senders through beta 106 omitted the marks and sorted the
list as text. A receiver uses those rows as sent.

In `the_model_list_costs_only_its_names_levels_and_true_marks`, 12 Codex models,
6 Claude Code models and 20 models from each of three OpenCode providers take
10,785 bytes of JSON including the fingerprint, up from 10,741. Two `hidden` marks
and one `retiring` mark add 44 bytes. The packed mail frame with fixed timestamps
and message number takes 856 bytes, up from 828, before relay addressing.
At 2,118 models the same marks take the JSON from 279,547 to 279,591 bytes.
No history travels with it. `the_same_models_never_go_twice_however_often_a_computer_connects`
checks that neither reconnecting nor changing conversations resends the catalog.

Only a picker requesting `signIns=1` gets `toSignIn`. Two copies of a full 2,000-model catalog
produce one 238,194-byte JSON array (the newest names only), measured after encoding the route
reply in `only_the_newest_names_are_sent_once_for_a_full_catalog`. The containing key adds 12
bytes. A caller with the list returns the opaque `signInsRevision` in the query. A match sends
`signInsUnchanged` and the revision while omitting the array. The complete generated JSON
fixture measures 238,572 bytes on the first read and 390 on the matching read, before transport
encoding. This uses the existing account and model lists. A saved catalog from beta 105 lacks
a local receipt time. Its first fingerprint requests confirmation through the existing
copies request. If that answer is lost, a matching fingerprint after the usual retry
interval can ask again. The receiver saves the time even for identical names. Later matching
fingerprints need no request, including after restart.

### A sign-in with a known end

The optional `signInEndsAt` field adds 29 JSON bytes for a 13-digit timestamp on an
existing account row. No separate mail or countdown is sent. With 2,000 accounts and
4,000 history entries, adding or clearing a date costs under 256 bytes in the serialized
copy delta before mail framing (`sign_in_end_costs_one_date_in_an_account_delta`).
An unchanged reading publishes nothing.

The existing blocked notice adds `data.signInWait` once per waiting account on its
computer. It costs 27 JSON bytes for the default Claude Code provider. The same change
in 4,000 history entries stays under 256 bytes as a copy delta
(`sign_in_end_keeps_one_blocked_notice_overnight`).

### Moving to a computer without a sign-in

A move between two computers with `sign-in.waits` adds 19 bytes to the existing
check. Its reply adds one `needs` when applicable, 174 bytes for the Codex example.
Neither addition includes history. The test
`sign_in_costs_one_flag_and_one_answer_even_with_many_side_chats` measures JSON
before compression with 0 and 2,000 side chats. Earlier computers get neither
addition. A waiting batch carries `afterSignIn` once in the queue header, 19 JSON bytes with
either 0 or 2,000 ordered IDs (`carrying_batch_order_costs_one_flag_regardless_of_history`).
A source refuses a move to an incompatible computer locally. There is no extra round trip
or traffic while a conversation waits.

A full announcement spends 17 JSON bytes on `moves.projects`, replacing a
21-byte feature name. `the_project_feature_replaces_one_name_in_the_announcement`
measures the four-byte saving before compression. With no other computers,
the publisher sends nothing. With a peer on beta 105 or later, an unchanged
announcement reuses its revision. The initial empty move list is unchanged
and has no repeat timer. Idle project moves add zero bytes.

For a project, a refused agent check returns the position of the conversation in the
request. The source resolves that to the selected session without another message.
`a_refusal_returns_one_position_even_for_thousands_of_conversations` measures 10 extra
JSON bytes for the first conversation and 13 for the 2,000th side chat. No history
travels in this check. A successful answer and earlier versions pay nothing for it.

When home keeps a project snapshot, the existing switch reply carries its move
ID in `accepted`. This adds 34 JSON bytes for a 20-byte ID. A released return
omits it. `switch_reply_only_names_the_accepted_snapshot` measures both replies
with 2,500 sessions and generation 1,001. Replay uses the original decision.

## Insights with the screen closed

`usage-on-demand.test.mjs` starts two real residents on a private relay with
3,001 counted calls on Lab before Studio comes online. Neither screen asks for
Insights. On the beta 105 code, Studio sent 31 `seat.insights` frames (6,806
bytes) and Lab sent 30 (27,202 bytes) in the first minute. The payload here
compresses particularly well because the synthetic calls are much alike.
The old once-a-day catch-up also ran for a missing first copy. Each advancing
page immediately asked for the next, paced to one 100-record page per two
seconds per reader. Several readers can therefore generate about 90 to 120
pulls a minute together. The aggregate log can't assign those to one laptop.

With the first daily check due in 24 hours, both computers sent zero frames and zero bytes for
that minute. Reading the record view on Studio transferred the 3,001 calls in 31
pages, one request per page (6,790 bytes out and 28,115 back). The test
also closes the screen after the first page and checks that the cursor stops
until it opens again. A one-row lookahead
lets even a full final page finish without a request for an empty answer.
The index test exercises that boundary with exactly 200 records and the
same saved cursor after reconnecting. With 12,000 prior records, 60 new
calls sent 60 records in 60 frames (54,060 bytes with the unpacked codec).

The daily copy test advances the saved time on a stopped reader without
touching its cursor. Neither computer opens Insights. Lab's first 101 calls
arrive in two pages a minute apart. The next day Studio asks at the cursor
it committed, even though Lab last saw the start of that final page. Only
the new call comes back (225 bytes out, 533 back). A day with no change costs
one cursor and one empty answer (227 out, 248 back). Even uncompressed,
that answer fits 250 bytes of JSON in this fixture
plus 48 bytes for the seal, five for the frame and 17 for the address.

## Opening Insights before the daily copy

The two-resident test in `usage-on-demand.test.mjs` spreads 500,000 calls
across a year, 200 per conversation. Studio has none of Lab's records.
It asks through the desktop summary route on the two-second update cadence.
Counts include requests and sealed replies, including split frames.

| Days | Bytes both ways | First complete screen |
| ---: | ---: | ---: |
| 90 | 14,926 | 4.46 s |
| 30 | 6,100 | 2.24 s |
| 7 | 2,227 | 2.31 s |
| 1 | 1,182 | 2.01 s |

The test holds each selection below the 100,000-byte screen budget.
Drilling into provider, model, computer and conversation took 843 to
2,278 bytes each. After copying a hundred calls, the same 90 days cost
633 bytes for a request and confirmation. The test allows two 512-byte
envelopes for the cursor, key, digest, dates, readiness and framing.
It checks the chart and each ranking against the independently counted
total. A separate three-page copy checks the handover to complete records.

A denser replay put the same 500,000 calls inside 28 days. On the old
reader a minute on the 30-day screen moved 171,677 bytes in both directions.
The last read showed 275,154,821 of 49,147,400,091 tokens. With summaries,
the first complete read came at 8.2 seconds and the minute cost 57,555 bytes
(885 out and 56,670 back). The next minute with the screen closed cost zero.

## A move requested in conversation

`computers_read` sends zero bytes. The full feature list gains 14 bytes for `moves.tools`, with
no change to an unchanged announcement. A cross-computer lookup adds at most 1,034 bytes for the
project choice already bounded by Runs on. The person's words stay with the asker. A direct move
adds 14 bytes for `direct` in the uncompressed manifest. The next step rides in its existing queue.
`a_tool_move_adds_one_stable_message_only_to_the_departing_copy` measured 494 bytes before
compression for a 17-byte step with its queue position, among 2,001 sessions and 3,000 older
messages. The test keeps it under 640 bytes. Replaying
the same move or combining it with an interrupted turn adds no second message.

A project carries its final pass number and 64-character pack digest in the existing
manifest, 76 bytes before compression. Both sets of file revisions stay local. A late
save before the switch uses another numbered pass containing the differences. A bot's
installed folder proof, the approval record and its queue ranks add no status messages.

For a bot, the destination-specific choice is a count and a 43-character revision. The
3,000-session case in `moves::batch` bounds it at 120 bytes with no exceptions. Names and
reasons for those staying, and optional settings choices, each have an 8 KiB budget. Sending
the choice back adds 61 bytes for `takeSessions` plus only the settings ids selected by the
person, if any. The session list stays on the source. The usual moves carry each conversation
once, and only the bot bundle includes the result (up to 8 KiB of words about sessions left
behind plus a short count). There is no batch status poll between the participating computers.

Looking at a sleeping bot’s sessions uses the session list already here and sends zero bytes.
The source checks the same selection revision on waking. The bot’s progress uses the existing
move response. Observers advertising `moves.tools` get the line only with an ordinary move
notice. A new line alone sends zero bytes. In `moves::notices`, `Moving “Website header”, 2 of 3`
adds 49 bytes to the serialized list of 20 moves with 50 conversations each. A change of stage
with that line fits in a delta under 400 bytes. Earlier readers receive zero additional bytes.

The three-computer scenario in `agents-computers.test.mjs` holds 18 other moves of
50 conversations each. Among 2,002 sessions, a bot with 3,000 old messages moved with
one session. The `move` frames in both directions carried 149,297 bytes. The observer
received 2,498 bytes in eight `moving` frames from the source, the largest 431 bytes.
The test keeps the transfers under 225,000 bytes and the source notices under 4,500
bytes together and 750 bytes each. Ten reads of the computer choices sent no move
frames or remote requests.

## Watching a move between two other computers

The move scenario in `moves.test.mjs` uses three residents and twenty active
moves of fifty conversations each. Ending one move used to send nineteen
rows twice, 31,372 bytes total. It now costs 266 bytes in one frame to the
observer. Discovering another session in the same stage also costs one frame.
Both changes must stay below 600 bytes each. With beta 105 observing, it
gets the nineteen rows in one 15,686-byte frame. Neither participant needs
a report on a move in its own journal.

Over the next minute the old sender repeated the two frames (31,373 bytes).
Now it sends no separate move frames. The regular activity heartbeat checks
a digest (43 characters for live moves) and repeated identical heartbeats
can still use `still`. At sixty unchanged minutes that's 1,882,380 bytes
an hour of separate snapshots avoided. The two-computer test checks four
quiet minutes, loss of a removal, and the guard against deleting a moving
bot even if the observer restarts before the others reconnect.

## A call while Insights is open

In `usage-on-demand.test.mjs`, Studio opens seven days across three computers.
Lab has 12,000 calls in 2,000 conversations and then records one more. Spare
has none. Counting the pulls and sealed answers, that change took 72,723 bytes
in seven frames before and 1,401 in four after. Lab's answer fell from
71,849 bytes to 520. At one change each 20 seconds the exchange would cost
13,090,140 bytes an hour before and 252,180 after, excluding the first read.

The test checks the chart, each ranking and the total. The first answer is
large. A change must fit under 4,096 bytes and one exchange with each peer.
Only a reader holding the exact answer to this query asks for changes. A
missed answer, missing base or older reader can always use complete groups.

## One computer working while nobody looks

Run `relay-bill.mjs night --size real --settle 0.7 --out night.json` with a
debug resident and a local relay. On macOS, set `KUVO_TEST_PROFILE` to a
scratch file prefix to sample the receiving process every 2 ms. The report
includes process CPU seconds from `ps`, the relay's counts in both directions,
outgoing mail by sender, recipient and kind, and events read on the local line.
The relay sees addresses and sizes. Only the sending resident knows the
kind. The report matches each sender's encrypted lengths in order, including
WebSocket framing. Equal sizes can make kind attribution ambiguous. The
totals come directly from the relay tap. A joined message counts once under
the first field recognized by the traffic counter.

Studio is main. Lab has 4,600 of 5,000 sessions, including a conversation
with 3,000 turns. Spare has 200 drafts. Studio has the remaining 200 and
3,000 queue items. Each computer also has a bot. Lab streams two scripted
40-second turns with five chunks a second and four commands each, starts
a background command, wakes a bot for a 20-second turn and edits the queue
every ten seconds during the two turns. No account or model is needed.

Each case lasts one minute. Spare follows the app's lists, waiting counts,
bell, usage and other workspace topics over a local line. A visible
conversation adds its folded transcript, asks, queue and suggestions.
The other page is Computers. A hidden window, lock and sleeping display
share the same subscription state. The app already drops conversation
follows after three seconds and keeps its revision. Idle time alone does
not hide a visible window. The last case drops all topics before closing,
since a disconnected line keeps its topics for two minutes. This exercises
the subscriptions through real residents without running a window manager.

The Work Queue sends a request to the main and the accepted changes to both
members. Each needs current copies for local reads and takeover. The session
lists supply work state for the queue and asks for the badge. Bell notices
and bot work remain live without a window. Only a reader of the conversation
needs its steps or words. Checks of shared copies, directory and activity
messages and WebSocket control traffic are included in the totals.

A peer edit or a confirmation used to invalidate both the sidebar and
waiting count. The 5,000-row regression compares both against a fresh
merge after each event. Beginning a turn, confirming and ending it now
require only the initial build per reader, down from four. Changes of
ownership, membership, standing and archival still take the full path.

The randomized check also compares 3,200 changes across five computers
with a fresh merge. It checks the rows the reader received, every sidebar
field and waiting counts, including moves, leave and return, changes of
order and work started by other sessions or bots.

### Five sessions and more recipients

Add `--busy` to `night --size real --settle 0.7`. Five sessions and two
sessions they started each work for 48 seconds. Starts are 750 ms apart.
Two bots wake for 24 seconds each. The test verifies all nine are active at
once. Five native helpers also have saved history under their parents.
The scripted turns produce 64 commands with 1,600 output lines apiece
(4,102,720 bytes altogether). Steps stay folded. The background command
and four queue edits still run. The extra case `away-followed` tells the
resident the person is away but deliberately keeps the conversation open.
In `hidden` it drops the conversation while keeping the same away state.

Add three awake members with no app to measure the same five recipients.
Run both minutes in order so the directory and lists have settled.

```sh
node protocol/conformance/relay-bill.mjs night --busy --extra --size real --settle 1 --only 'away-followed;hidden'
```

The following table counts bytes in the hidden minute including WebSocket
framing. CPU is process seconds on Spare, measured separately. Adjacent
changes may land in the same 250 ms publication interval, so totals can
vary even with the same work. The single-turn budget below holds the
number of changes fixed.

| Six computers | Relay in | Relay out | Lab sent | Spare received | Lists and notices | Queue | CPU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Before | 92,826 | 91,890 | 77,738 | 17,944 | 75,035 | 9,796 | 3.11 |
| After | 76,198 | 75,554 | 62,331 | 14,680 | 59,646 | 9,803 | 0.97 |

Both runs used debug residents on macOS. Before this change Lab sent
22 list edits and nine separate notices to each of the five recipients.
The later run had 18 list edits per recipient, including the notices.
Neither hidden minute had a conversation follow. The difference in
publication counts contributes to the saving alongside the smaller
number of messages per publication.

With `--background` only the receiving process gets background priority
on macOS. It measures sensitivity to scheduling while the machine stays
awake. The test uses local traffic and scripted sessions. It cannot tell
what a particular installed computer received overnight.

## A long turn on the setup lists

In `setup-list-traffic.test.mjs`, Lab has 2,000 sessions. During one turn
the agent writes twelve chunks and runs twelve commands. Studio and Spare
both see the Work Queue item go from To do to In progress and back. Both
need the running state even with the app closed. The saved changes were the
start (running, at work and the update time) and the end (those fields and
unread). There were no intermediate tool updates on this path. The aggregate
traffic counter cannot identify the fields in historical messages.

Those four edits to the two peers and four receipts cost 2,357 bytes.
With a small edit checked by the next base or heartbeat, the four edits
cost 1,776 bytes and no separate receipts. At 100 outgoing edits per minute
across a setup, that mix projects to 3,535,500 and 2,664,000 bytes an hour
respectively.

Counting the two separate end notifications too gave 2,387 bytes in six
frames. A small notice now travels with the list or activity change already
going to that reader in the same round. The same turn took 2,070 bytes
in four frames. The test holds the 2,200-byte budget including notifications
and checks both bells. With a previous executable it also checks an edit
sent back by that computer. A notice alone still goes immediately.

The recipient handles each field independently. If keeping a list edit
or an agent announcement fails, it still takes the accompanying question.
The failed update keeps its previous revision for the next inventory check.
Retrying after the file becomes writable leaves only one question. The
same tests block each of the notice and Activity files in turn and check
that the other update still arrives.

A bot's name or job appears in the agent announcement and no longer repeats
its unchanged activity. The two-computer tests drop an edit and check repair
both at the next edit and after silence. Earlier readers still send receipts.

## A reconnect with a Library edit in flight

`reconnect.mjs` starts three residents with 2,000 Library rows, 180 archived
chats and 300 Work Queue items. Studio changes one row of each. Spare saves
the Library edit but Lab loses the packet and disconnects. Studio makes two
more edits. On Lab's return the Library exchanges, including the lost edit
and Spare's updates, fell from 62,372 bytes in 23 frames to 2,293 in five.
That's also the hourly cost at one such reconnect an hour. Unchanged
reconnects sent zero Library frames.

An enqueue could displace the only base Lab actually had. Each peer keeps
its latest base and the sender shares up to four displaced copies, at most
6 MB together. A reader ignores an edit if it has the result already. After
a gap it names the digest it really has. A reader starting with nothing or a
sender missing that base can still use the whole copy. The test requires
all rows to converge, with at most six Library frames under 6,000 bytes
together for the edits. It checks a lost copy and a restart separately.

## Searching a sleeping sandbox

The traffic test in `kuvo-box/src/setup_search/copy.rs` counts both directions
of the copy protocol at the relay send boundary. It uses the memory mail splitter
and packer, including the message number, sealing overhead, destination, two
delivery markers per call and replies. The setup's existing presence traffic
and transport framing are outside these counts.

| Change | Bytes |
| --- | ---: |
| First 200 conversations, 199 of 30,000 bytes and one of 390,000 | 1,401,076 |
| Extra comparison after stopping during the first copy | 1,390 |
| Insert 2,000 bytes into the long conversation | 1,619 |
| One hour without changes | 0 |
| First hour with a full disk, eight attempts at one 256 KiB batch | 466,360 |
| Wake with the same index and go back to sleep | 750 |

The fixture uses repeatable synthetic words, file numbers and identifiers.
Each committed batch survives loss of its reply. The test discards the
sender's state, reopens SQLite and refuses even a read of an acknowledged
conversation. A separate 5,000-conversation case holds the compressed edit
under 2 KB. The holder's directory names a rental when it takes the copy,
without publishing a new receipt there on every turn.

The failure test pauses the clock and limits SQLite to its existing pages.
The holder answers checks but has no space for the 256 KiB batch. Even with
index updates every five seconds, the first hour has eight attempts at
0, 15, 45, 105, 225, 465, 945 and 1,905 seconds. Each includes the digest
exchange, the compressed batch and the refusal. Delays double up to one hour
and reset when the copy succeeds, the holder changes or it comes back online.

If only one row fails validation or a constraint, the holder commits the
other rows and acknowledges the refused revision. Even after a restart
the rental sends that conversation again only when it changes.

A Vault grant includes the item revision with the existing request. A 22-character
revision adds 40 JSON bytes per grant attempt, independent of the list or history
(`a_lost_grant_reply_never_allows_the_replacement`, 5,001 items). No new messages
or idle bytes. The signed list and its distribution are unchanged.

A superseded handoff leaving the last 50 Work Queue events adds 0 bytes to
either encoding. When the latest handoff leaves, the same change adds 31 JSON
bytes for `assigneeByUser` if a person made it. A peer that needs the full field stamp
gets 106 additional bytes including the stamp with a 13-digit time and 11-character
writer. An agent's edit adds one more byte for the minus sign. The other
three names are shorter. Each field travels only when it changes. No added message or idle traffic. The regression
`keeping_a_persons_decision_costs_one_field_when_history_moves_on` compares
both encodings with 3,001 items and 3,000 notes on the edited item.

### Waiting for a command

The existing Activity row can say `command` when the turn ends. A peer on
0.8.0 skips just that row as it reads the part. No job ID, command, output,
timer update or separate notification crosses the relay. The existing digest
suppresses repeats. In `a_command_wait_uses_the_existing_activity_row_and_no_history`
one active session among 4,000 idle sessions takes one 128-byte JSON part for
either `working` or `command`. No conversation history enters the part.
