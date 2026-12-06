# Rented computers on boat.dev

Design · 3 December 2026 · #5065. Keep boat for the EU-first launch. Rentals are
normal Linux computers, not command sandboxes. See [account plans](account-plans.md) and
[provider research](kuvo-code://open?session=ses_23d0ed31f000ZCmSJwZqpndOp6)
(`notes/research/sandbox-providers-1203.md` in the research session's workspace).

**Make and join.** When Creem confirms payment, the account service reconciles one
durable rental with one boat machine (recover incomplete creates before retrying).
Boot plan-sized Ubuntu with the signed Rust box and keeper enabled by systemd.
A short-lived, single-use claim bound to the rental, setup and new computer key
redeems the main's encrypted installer invitation through [existing enrollment](how-kuvo-works.md).
If the main is away, retry. Keep the computer identity on disk; one Computers row
with its plan (“Getting ready…” until joined). The service owns provider state; the main owns membership. Extend
account ownership to exclude rentals: the eligible non-rental peer holds the account
bearer, with existing safe handover rules.

**Sleep and work.** Idle means 15 continuous minutes without a running turn, queued
ready work, agent-started command or background job (including detached processes),
open terminal, active user view or wake/check due within two minutes. Passive lists
don't count; view leases expire after 60 seconds. The box tracks jobs until exit,
drains and flushes state and fences new work before normal snapshot stop. The service
serializes stops and starts: new demand cancels an ongoing stop or resumes afterward.
Hand over the main lease before stopping if a peer is available; rentals aren't
preferred as main. The box heartbeats to the lifecycle broker every minute; the
service renews a two-hour boat auto-stop lease, capped at entitlement expiry, so a
lost box/service eventually stops. No keep-on switch or hour cap on any plan:
legitimate long-running work renews the lease throughout.

**Wake on use.** Any paired computer can request wake with scoped authorization.
Opening a live session, terminal or files, sending or starting work wakes it, not
browsing cached lists. Extend [message delivery](message-delivery.md): the nearest
box durably accepts the send at once in its conversation outbox and requests wake.
Add bounded relay custody of encrypted pending sends so they reach the owner even
if the sender leaves; until custody is confirmed the sender remains responsible.
Retry the same operation ID; owner deduplicates, preserves order and acknowledges.
Subscription Ready includes sleep; connection readiness requires an authenticated
peer answering, not boat's running state. Target 10 seconds to connect (95% within
30 seconds, measured cold). Where the user acted, show “Waking Sandbox…”, after 15
seconds “Taking longer than usual…”, after two minutes (or a refused wake) “Couldn’t wake
Sandbox” with Try Again, retaining the queue; the Computers row says only “Waking…”.
Boxes supply these states; clients only draw them. Never Offline, away or asleep for
normal sleep (“Standby · wakes automatically” on its page); keep the cached transcript visible.

**Scheduled work.** The account service holds each rental's next UTC wake/check
deadline and revision, not the instructions; the box's `kuvo_work::wakes` owns routines,
time zones and firing. Mirror every mutation durably, including cancellation/move
(fence old owners); require acknowledgement before stop. Wake two minutes ahead,
hold the due request until the box acknowledges firing or a replacement revision;
reconcile overdue occurrences by stable ID and existing missed-run rules. Use service
UTC and synchronized guest clocks, monotonic idle/lease timers; warn above 30 seconds
skew and stay awake until synchronized. Watches check on their own computer:
minute-cadence watches and frequent routines keep it warm, not a start every minute.

**Data.** boat [stop](https://docs.boat.dev/snapshots/stop) saves disk, not reliable
RAM ([exclusions](https://docs.boat.dev/snapshots/whats-saved)); public retention is at
least 14 days, cleanup report-only today. Refresh paid rentals still stopped on
day seven with one start/stop (confirm with boat); alert on failure, save a named snapshot by day 12
if still stopped. No separate backups: Kuvo's own state already copies to the
user's main computer and projects live in git. Disk loss loses uncommitted
changes; never silently replace it with a blank machine under the old identity.

**Cost and failures.** One in-flight start per rental; coalesce wakes, reserve capacity
for paid users and retry at boat's retry time with bounded backoff and jitter.
`BoatWatch` monitors wallet, refused creates, start windows and spend; pause new sales
early. If boat is down or full, queue work and show retry status. If renewal fails or
the plan ends, refuse new turns and checkpoint/stop at expiry, interrupt unfinished
turns without silently replaying. Keep the machine for a 14-day export window from
expiry regardless of last stop date (renew/export only, no normal wakes; emails days
0, 7, 13), then revoke membership and delete the machine. Refund or
dispute: revoke and delete immediately.

**Security.** No boat key or account bearer in guests or keys in images/logs. The
service holds billing, mapping, deadlines and lifecycle-only boat credentials
(no command access), not plaintext conversations or agent sign-ins. A narrow
authenticated broker allows own-rental claims/heartbeats/deadlines and setup-authorized
wakes. Host-enforced networking blocks other tenants, the broader account/control APIs
and direct SMTP/25 even for guest root.

**Updates.** Never wake just to update. On wake refresh stale announcements (#5507),
prepare the latest signed release and switch/roll back through the existing keeper
and fleet rules at a safe point; jitter catch-up downloads, skip intermediate releases.

**Built (12-06).** A real boat client from boat's API reference, on only with every setting valid and
`BOAT_LIVE=1`; admin grants so the owner rents through the normal flow without paying; the
template build (`account/boat-template/`); the broker host; and the acceptance checklist, all in
[the account README](../../account/README.md#rented-computers-on-boatdev).

**Build in order (engineering days).** Codex: (1) account reconciliation, claims,
enrollment and isolation (4–6); (2) box activity, stop/lease and wake delivery incl.
relay custody (5–7); (3) deadlines, updates and cost alarms (4–6);
(4) real-component scenarios and boat test-account lifecycle/limit tests (3–5).
Claude: existing Computers/session screens draw these states (1–2), after picked
light/dark drafts. User supplies account/env setup later. Before sales confirm with
boat **stopped disk retention/refresh and snapshot restore**, **extra-start charges
and quotas** ([limits](https://docs.boat.dev/limits)), **host-enforced tenant isolation**;
also commercial approvals and plan disk sizes.
