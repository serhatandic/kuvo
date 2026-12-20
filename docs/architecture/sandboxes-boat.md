# Rented computers on boat.dev

Rentals are normal Linux computers on boat.dev, not command sandboxes. See
[account plans](account-plans.md).

**Make and join.** When Creem confirms payment, the account service reconciles one
durable rental with one boat machine (recover incomplete creates before retrying).
Boot plan-sized Ubuntu with the signed Rust box and keeper enabled by systemd.
A short-lived, single-use claim bound to the rental, setup and new computer key
redeems the main's encrypted installer invitation through [existing enrollment](how-kuvo-works.md).
If the main is away, retry. Keep the computer identity on disk; one Computers row
with its plan (“Getting ready…” until joined). The service owns provider state; the main owns membership. Extend
account ownership to exclude rentals: the eligible non-rental peer holds the account
bearer, with existing safe handover rules.

**Sleep and work.** The broker sets the idle window (60 minutes on boat). Idle means
that whole time without a running turn, queued
ready work, agent-started command or background job (including detached processes),
open terminal, active user view or wake/check due within two minutes. Passive lists,
including Work Queue copies and list subscriptions, leave the clock alone. An internal
read can delay a stop until it finishes. Building a project pack and sending each
chunk count as work, so the idle window starts again after each transfer.
Live conversation views hold a renewable
lease. The box tracks jobs until exit,
drains and flushes state and fences new work before normal snapshot stop. The service
serializes stops and starts. A refused drain or a definite rejection of the
initial stop advances the demand revision so the guest can take work again.
If the stop might already be taking a snapshot, work waits for a confirmed
stop and resume. An unacknowledged stop is unsafe to cancel locally.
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
A connected guest waiting to sleep can withdraw its drain on the next heartbeat
when a session start arrives. Only a paid broker reply allowing work after
withdrawal or a new authorized demand reopens admission. A start can wait up
to 90 seconds for that permission. Peer mail retries with the same call ID.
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
boat's alarms (wallet, refused creates, start windows and spend) pause new rentals at
boat early; with another provider set up (`account/src/providers.ts`), new rentals go
there, and sales pause only when every provider is paused. A create refused in a way trying again
won't change (the key's scopes, a setting) stops: the rental is failed with its reason, boat is
paused, the admin is mailed, and the app says it couldn't be made and that Kuvo has been told. A
paid one's plan ends at once and its payment is refunded through Creem by itself (the app says so
once Creem confirms it); a granted one is tried again when the account service restarts. Any other
call boat refuses for good pauses boat too, and the admin is mailed what was refused. Paid ones that can't be made for two different accounts within a day pause every provider until the admin ends it (a run of failures: `checkFailureRun` in `account/src/pauses.ts`). Two boat keys: the sandbox key makes and
manages machines and never reads the account; the account key (the Vault item
`BOAT_SUPER_KEY` on the server) reads boat's limits and never touches a sandbox. Without it, or
when it can't read them, the admin is alerted and nothing is paused. If boat is down or full, queue work and show retry status. If renewal fails or
the plan ends, refuse new turns and checkpoint/stop at expiry, interrupt unfinished
turns without silently replaying. Keep the machine for a 3-day export window from
expiry regardless of last stop date (renew/export only, no normal wakes; emails days
0 and 2), then revoke membership and delete the machine. Refund or
dispute: revoke and delete immediately.

**Security.** No boat key or account bearer in guests or keys in images/logs. The
service holds billing, mapping, deadlines and lifecycle-only boat credentials
(no command access), not plaintext conversations or agent sign-ins. A narrow
authenticated broker allows own-rental claims/heartbeats/deadlines and setup-authorized
wakes. The web is open like a person's own computer: boat blocks direct SMTP/25 on the
host, even for guest root, and each sandbox is its own VM. Kuvo and its agents run as
`kuvo`, with no general sudo, no access to boat's `user` home and no access to the
system Docker socket. Root applies the nftables rules at boot before the user manager
and again on each Kuvo start. They block private, metadata and CGNAT destinations
with the existing loopback and DNS exceptions. The account API has its own checks.

Docker and Compose use a rootless daemon in `kuvo`'s user service. Container root
maps to `kuvo`. RootlessKit gives the daemon a separate network namespace and
`slirp4netns` opens outbound sockets as `kuvo` on the host, so nftables sees the
same socket owner as for the agent. Setup also applies the same policy to the
subordinate UIDs in case a process uses one directly on the host network.

The sole sudo grant is the root-owned `kuvo-install`. It accepts exact package
names, clears the environment for apt and uses Ubuntu's archive key and separate
Noble indexes for main and universe. It forbids removals and checks packages and
dependencies for privileged files such as system services and sudo rules before
installation. Ubuntu's package maintainers and their root installation scripts
remain trusted. Setup installs this policy and `/opt/kuvo-rental/prepare` once.
The latter runs as root on each service start. Keeper updates replace neither.

**Updates.** Never wake just to update. On wake the resident asks the keeper to check
the installed channel immediately and refreshes stale announcements. The shell keeper
runs rescue inside the rental service on startup and every 20 rounds (about five
minutes). Cron is disabled there. Checks and downloads leave the idle clock alone.
Local preparation can run alongside turns. The keeper selects a signed release only
between turns, at or after its signed switch time. Preparation, switching and trial
can delay standby for up to three minutes past the idle deadline, including retries.
The usual trial and rollback rules apply. A sandbox from before these updates needs
a release containing the updater installed once, or a fresh rental from an updated
template. Waking it alone does not upgrade that older release.

**Built.** A real boat client, on only with every setting valid and `BOAT_LIVE=1`; admin grants so
the owner rents through the normal flow without paying; the template build
(`account/boat-template/`); the broker host; and the acceptance checklist, all in
[the account README](../../account/README.md#rented-computers-on-boatdev). Existing
Computers/session screens draw these states; boxes supply them. Interim, for testing only while
boat's trial won't save a template: rentals can start without one, each running the template's
setup script itself and downloading a pack the broker host publishes (`BOAT_SETUP_*`); production
starts them from the saved template.

**To confirm with boat before sales:** stopped-disk retention/refresh and snapshot restore,
extra-start charges and quotas ([limits](https://docs.boat.dev/limits)), and host-enforced tenant
isolation.
