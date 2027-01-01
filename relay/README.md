# Kuvo Link relay

Forwards encrypted traffic between box peers and between paired clients and
boxes. The relay cannot read the traffic. It also serves signed setup lease
requests at `POST /setup-lease`, and renewals on the main computer's own connection,
keeping the main-computer lease, authorized roster and Work Queue number floor in
`DATA_DIR/setup-leases`. The retired phone app's push
registrations and pushes are closed: an old phone or box may still send them, and they're dropped unread.
Signed setup members can also hold a peer-encrypted owner request at `POST /custody` while a
rented computer wakes. The relay verifies the current setup signing roster, cannot read the
ciphertext, and holds it in `DATA_DIR/custody.sqlite` until the recipient releases it or five
minutes expire. Each setup can hold 32 operations, 256 KiB of ciphertext total,
24 KiB per operation; the relay as a whole holds 4,096 operations and 16 MiB. Acknowledgment deletes
the ciphertext immediately; only a short-lived receipt remains to prevent a repeated operation
from restoring it. The sender retains its local outbox until the owner itself acknowledges.

The signed envelope accepts either `data` (the original base64url) or `json` (the exact signed
JSON text). Both use the same signing domain and bounds. In the text form the sealed mail is
base64url only once. For 12 KiB of ciphertext, the signed request in `test/custody.test.ts`
falls from 22,319 to 16,797 bytes. Deploy the relay before senders begin using this form.

A signed `take` without `head` returns all pending messages as before. Use `head: null` to read
only the oldest. If the recipient still holds that message it can send
`head: {sender, id, expires}` instead and get just those fields back. A mismatch returns the oldest message with its
payload. No read moves the queue. Only that recipient's signed `ack` releases the message before
expiry while both computers remain members. After a failed commit or a restart, use `head: null`.

The owner can attach a sealed Mail frame as `receipt` to its signed `ack` (base64url,
at most 4 KiB decoded). Saving the first decision and removing the payload are
one transaction. A sender recovering an answer before another start can sign
`action: "receipt"` with `recipient` and `id`. The reply is `{state:"missing"}`,
`{state:"held",expires}` or `{state:"taken",receipt?}`. Only a verified owner
decision can settle a draft. An older owner's bare release has no decision.
Decisions remain in a separate table in the same store for up to a day, at most
32 per setup and 4,096 overall. They never take the space reserved for pending
drafts. Removal retires both kinds of records.

Only a new hold (HTTP 201) can start the computer. The relay commits the message before
asking the broker once. The optional signed field `wake: false` stores a message without
asking, for example when an earlier draft already started the computer. A duplicate
(HTTP 200) returns the original expiry and wake outcome while the hold lasts.
If only a sealed decision remains it returns that record's expiry and no start. It cannot replace the message,
extend custody or start the computer. A restart or expiry never starts anything.

The `json` receipt adds `wake` to `held` and `expires`. The values are `accepted` for a
broker 202, `refused` for a negative response, `pending` for no answer within the first
500 ms, and `unavailable` when skipped or no outcome is known. A later duplicate
can report the completed result. The field adds 17–21 bytes. A `data` sender still
gets the original receipt immediately. Neither acceptance nor release confirms delivery.

Only the sender decides when to try another signed `wake`, which stores no message.
Holds and explicit starts share a broker request per setup and recipient for ten
seconds in one relay process, even after refusal. A relay restart clears that
short window and preserves the per-hold result. Confirmed removal clears the
member's pending mail and start. Before readmission the relay clears any
leftover ciphertext from the previous membership. The relay expires old records even when idle. The existing custody volume,
broker URL and secret suffice. Deploy this relay before sending `wake: false`.
The internal broker call adds a boolean `held`. For an identified sandbox the
account service logs only the UTC time, sandbox ID and either “held message”
or “plain wake”. Both services accept an earlier counterpart.
See the [Kuvo Link protocol](../protocol/PROTOCOL.md).

## Run it

From `relay/` on Node 24, run `npm ci`. Start a local relay with
`HOST=127.0.0.1 npm start` (port 8790 by default). Run `npm test` and
`npm run typecheck` separately. Tests start their own listeners.

Settings come from the environment:

| Variable | |
| --- | --- |
| `PORT`, `HOST` | Where to listen (`8790`, `0.0.0.0`) |
| `DATA_DIR` | Private data root for setup leases and custody (`./data`) |
| `CUSTODY_WAKE_URL`, `CUSTODY_WAKE_SECRET` | Optional private HTTPS account broker (HTTP only on loopback or the dedicated internal service name) `/v1/rentals/wake-from-relay` endpoint and scoped shared secret (at least 32 characters); both unset leaves custody without automatic wake |
| `TRUST_PROXY` | `1` behind a proxy on the same host, so limits per address use `X-Forwarded-For` |
| `LEASE_RELAY_HOST_IPS` | Comma-separated addresses boxes on this host connect from |

## Measure forwarding locally

Run `node measure-forwarding.mjs` from this folder on Node 24. Two loopback clients send
and verify 3,600 binary messages totalling 137 MB over a minute. Only the relay process's
user and system CPU time counts. MB refers to the incoming bytes, which go out again.
The proxy, TLS and the clients' encryption are outside this measurement.

On Node 24, `ws` can use the optional `bufferutil` native module for WebSocket unmasking.
Run again with `--js` to disable it in the relay. Platforms without a matching binary
can still forward using JavaScript. Add `--single-view` to either run for 900 messages
at the same average size, the 15 fps limit of one remote browser view.

## Logs

It logs counts only, never an address or anything sent: once an hour, how many devices are
connected, and how many connections and new setups its limits turned away and how many devices it
cut off as too slow.

Every minute the server chart can read one JSON line from stdout, for example
`{"relay_capacity":{"connections":12,"bytes_in":4080,"bytes_out":3780}}`.
Connections count all current WebSockets, including those waiting for hello. The byte counts
cover incoming and outgoing WebSocket messages since the last sample or startup, including
protocol messages. Both reset after each line. The relay sends nothing to OpenPanel.

## Short setup codes

Deploy the relay and both nginx snippets together for `POST /setup-code`. Only the trusted proxy
can supply a visitor address. It overwrites the forwarded address. Keep request and response
bodies out of logs. The index is a digest of the short code. A request carries the applicant’s
public key, name, system and proof. The relay supplies the source address. A single applicant
can wait on each code. Only after approval does the issuing computer send an encrypted invite.
Collection consumes that reply, leaving only a spent marker until expiry.
The applicant can also spend the claim with `cancel` using the same private reader token.
Desktop claims with `v:2` get an empty 204 on success. The version in the owner’s poll
tells it that it can use `check` with its owner token to learn
whether the request still stands without receiving the applicant details again. All operations check the
deadline even between sweeps. The limit is 10,000 slots, each for at most 15 minutes, three claim
attempts per code and eight per source with one replenished every 7½ minutes (IPv6 by /64).

Interim storage is process memory. A restart invalidates outstanding short codes. Before using
multiple relay processes, share atomic reservations, decisions, single-use collection and limits
in an expiring store. The setup lease needs no migration.

## Setup leases on disk

Back up `DATA_DIR/setup-leases` and restore it before starting the relay after data loss. Stop the previous relay, wait out outstanding grants (two minutes) and verify the backup includes all removals before serving it.

If everyone followed a later main, leave that computer running. Its signed renewal
can claim after the restored lease and restart grace end, provided its key and
signing key are still enrolled in the restored roster. This works with 0.8.0.
It requires a lease record. An empty directory cannot establish membership.

If an earlier build already saved an impossible count, stop the relay and affected
computers and preserve their state before repair. Recover the last known good
grant, including subsequent removals and the highest reserved item number.
Check the affected computers' saved grants (`run/setup-relay-lease.json`) against
that backup before reconnecting them. A computer with an impossible grant needs
a good copy of its own grant too. If a signed setup checkpoint already contains
the bad number, recover from the last good signed setup and reconcile later edits
before resuming. Never lower a signed number in place or discard the membership
record. With no verified copy, keep the originals for assisted recovery.

Each setup has one record in `DATA_DIR/setup-leases`. A new holder or term, roster or number floor
is written there and flushed before it's answered, off the event loop; a setup's later changes wait
for it. At most 128 saves wait at once, three of them being written; past that a change gets 503
and its computer asks again. When a save fails, the change isn't granted. When it isn't certain
whether it reached the disk, the setup is answered with what was certain before, and nothing more
is granted until a save succeeds.

A renewal that changes none of those stays in memory, and the record keeps its earlier end. A relay
that closes leaves these renewals in `DATA_DIR/setup-lease-renewals.json`, which the next one takes
up and removes. After a crash there's no such file: every lease is then taken to last until a
minute after the start, the latest the crashed relay can have granted, and is reported so (a
computer refuses a lease whose end goes back). Nobody can take over for two minutes after any start,
as before. The passes main computers renew with on their connections are only in memory: after any start
each signs one request. Leases that ended are written to their records within a few minutes.

## What's left for removed computers

A main computer that takes another out leaves its removal here, once, and needs to say nothing more: one that's
alone then keeps no lease and no connection. The removed computer gets it when it asks, says once that it's done
with a document it signed, and the main computer reads that the next time the person looks at their computers, or
as it asks for something else, and has the rest deleted.

It's one file for a setup, `DATA_DIR/setup-removals/<setup>.json`, with a row for each removed computer: when it
was left, the key that computer signs with, the removal's random number, and the removal, encrypted for that
computer, with who left it (typically 1 to 3 KB, 8 KB at most), until it signed that it's done (under 1 KB). Where it says instead
why it can't erase itself, that's kept beside it. A setup without one
has no file. Every change writes the whole file and flushes it: 48 KB
and 32 rows at most, and past either the ones left first go. Rows are deleted when the main computer has heard
of them, and after a year. 20,000 setups may have one, about 60 MB as usual and 1 GB at the very most; past that,
the one that left something longest ago goes, never the new one.

A computer that was removed never leads: its main says its key in the renewal with the list that no longer has it
(`removed`), and the lease's record keeps the latest 128 of these keys, whoever leads later and whatever list that one
took over with. They're saved with the list, so there's no moment between the two. A computer a list just misses isn't
one of them: a main that hasn't heard of it yet leaves it out too. One added again has another key.

No answer about a lease waits for the files of removals to be read. Work on them is done one step at a time, in one of the
three writers' turns, so a lease's save waits for one step at most; at most 64 steps wait, and two seconds for an
answer. When a removal can't be saved, the answer says it isn't kept (`kept: false`), and the main computer tells the
other itself. What can't be read or saved just then is answered 503, to be asked again. A damaged file is as if
nothing was left.

In `POST /setup-lease`, an earlier relay answers 400 to all of these:

- `action: "remove"`, by the lease's holder: `target`, `targetSign`, `operation` and `note`, or `note: null` to take
  it back. Where that computer already said that it's done with this operation, that stays and the answer says
  `done: true`: another main left it, that went before it heard.
- `action: "removal"`, by a computer something was left for: it, and who left it, leading the setup in that `term`
  (`holder`, `sign`), as only that computer's signature counts. Another may lead by now that never heard of it. Anyone else gets 403. The holder gets
  `done` instead: the signed documents of those that are done, or can't be. (Answers about its lease say
  `done: true` when there are some.)
- `{"done": {"d", "s"}}`, the signed document of one that's done (`completed`) or can't be yet (`review`): it may
  have no keys left to sign a request with.

One relay at a time may use a `DATA_DIR`. An earlier relay reads these records as its own and
ignores the renewals file and `setup-removals`, so going back to one shows leases in use ending when they were last
written: each is right again at its main computer's next renewal. A setup whose main computer
stopped in the last few minutes before going back may only be taken over once that computer is back.

## Deploy

`docker compose up -d --build` runs it on `127.0.0.1:8790`, for a proxy in front that ends
TLS, passes WebSocket upgrades, `/setup-code`, `/setup-lease` and `/custody` through, and sets `X-Forwarded-For`, so devices connect to
`wss://<your host>/`. Settings go in `.env` (see `.env.example`).

The public relay is `wss://link.kuvo.run/`, behind
`/root/projects/edge-proxy` with no published port: `.env` adds
`COMPOSE_FILE=docker-compose.yml:docker-compose.vps.yml`, and nginx reaches it on the
`edge-kuvolink` network as `kuvolink-http:8790`. `nginx/kuvo-link.conf` is that proxy's part:
`link.kuvo.run` and the old name for older apps, both behind Cloudflare, accepting only Cloudflare
on HTTPS, with per-route rate limits. HTTP serves ACME challenges and redirects to HTTPS.
Boxes move a saved old default address to `link.kuvo.run` when they start; an address the person chose stays as it is.
The shared http-level settings (load once) are in `nginx/01-kuvo-common.conf` and
the shared server settings in `nginx/kuvo-link-proxy.conf` (the edge includes it from
`/opt/edge/nginx/`). The container is capped at one CPU, 1 GB and 32,768 open files. These and the relay's
24,000 connections are configured ceilings. Measure capacity separately. Remember that each WebSocket also takes two connections of the edge's nginx, whose own limit
(`worker_connections`) is set in the edge project.

For the custody rollout, the existing writable `/data` volume also needs room for the bounded
SQLite database. Update the relay image and the two nginx snippets together (the new exact
`/custody` location permits 48 KiB signed envelopes, rate limits them and disables access logging).
Before recreating either container with the revised VPS Compose files (even with rentals disabled), create the dedicated internal Docker network `kuvo-custody`
(`docker network create --internal kuvo-custody`); attach only the relay and account services
(the revised VPS compose overrides do this). Set `CUSTODY_WAKE_URL` to
`http://kuvoaccount-custody:8791/v1/rentals/wake-from-relay` and
`CUSTODY_WAKE_SECRET` to the same new secret as `BOAT_RELAY_WAKE_SECRET` in Account; never use an
account/admin or Boat credential. Do not enable a public guest route to that endpoint. The account nginx exact location denies the public route; before live activation, enforce private transport access on the account listener as well. The account
broker remains stand-in-only until real guest enrollment/activity fencing is complete.

The deployment checkout at `/root/projects/kuvo-link` is a sparse checkout of
`serhatandic/kuvo` on `main`, with only `relay/` checked out. Keep the server's existing
`relay/.env` untracked and unchanged when updating it. From the checkout:

```sh
cd /root/projects/kuvo-link
git pull --ff-only
cd relay
docker compose build relay && docker compose up -d --no-deps --force-recreate --wait relay
```

## Limits

The relay checks each connection every 30 seconds, a twentieth of them at a time. A connection that has sent neither a pong
nor a message for at least 90 seconds is dropped at the next check. A connection whose reads the
relay itself has paused is not expired; its activity window begins again when reads resume.

A device sending faster than 500 messages a second on average, or faster than the device it
sends to takes them in, is held back (the relay stops reading from it for a moment) rather
than cut off; one that keeps on regardless is closed (4003). A device that takes nothing in
while 8 MB waits for it is dropped, and so is one where what waits for it hasn't moved at all
for three checks (whether or not the relay holds back its reading). Everything waiting to go out,
for all devices together, stays under 96 MB: past it, those with the most waiting are dropped first.

One address gets 64 connections at once, and the relay 24,000 from everyone (4005). An IPv6
address counts by its /64. Only a first lease counts toward the setup limits. One IPv4 address
or IPv6 /64 can start 20 setups an hour (refilling evenly) and 40 per UTC day, with 100 a day
across an IPv6 /48. Like the hourly limits these reset on a relay restart. Computers on the
relay's own host are exempt. An idle single computer needs no lease. Inviting another computer
or updating the roster after removal can still need one.

The relay warns at 125,000 stored setups and refuses new ones at 250,000 (503). Keep room for
250,000 inodes and about 1 GiB at 4 KiB per small file, or 3 GiB with every roster full, plus
filesystem overhead. A sample first record is 268 bytes with one computer, 360 with two and
11,952 with 128. Only the count stays in memory for inactive records. On Node 24, 100,000
simulated active renewals used about 194 bytes each on the heap and 522 each during close
(including serialization), about 125 MiB for 250,000 at close within the 1 GiB container.
These are sizing estimates. Check actual disk space, inodes and memory at the warning. An HTTP request must finish within 15 seconds, its
headers within 10. A device is told once when a device it sent to leaves
(another connection took its address, or it closed); each connection keeps track of at most
1,024 that sent to it and 256 it sent to, and past that those devices just aren't told.
