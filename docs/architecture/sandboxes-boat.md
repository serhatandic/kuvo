# Rented computers on boat.dev

Rentals are normal Linux computers on boat.dev, not command sandboxes. See
[account plans](account-plans.md).

**Before sales open**, every sandbox and the image used to start new ones must
run the release with directory locks for updates and turns, or a later release.
Upgrade the three existing sandboxes from beta.107 or 0.8.0 while no turn is
running. Check that the resident and rescue updater have both switched. Older
programs lock only files, which the disk can replace underneath them.

**Make and join.** When Creem confirms payment, the account service reconciles one
durable rental with one boat machine (recover incomplete creates before retrying).
Boot plan-sized Ubuntu with the signed Rust box and keeper enabled by systemd.
A short-lived, single-use claim bound to the rental, setup and new computer key
redeems the main's encrypted installer invitation through [existing enrollment](how-kuvo-works.md).
If the main is away, retry. Keep the computer identity on disk; one Computers row
with its plan (“Getting ready…” until joined). The service owns provider state; the main owns membership. Only a personal computer can hold
the account session. Follow the [ownership and handover rules](account-plans.md).

A holder supporting cancellation names its setup on the usual rental read.
If the provider reports that claimed machine gone or broken before confirmation,
the service keeps the identity and stops handing out its invitation. With an
older holder, the service remakes the unconfirmed machine as before and
the holder waits for the original reservation to expire.

The updated holder sees `checking_join` on the starting rental's usual read.
An activated member gets its outstanding `/joined` confirmation. The main
can retire a failed provisional guest only when its installer requires
activation and the matching recovery is still open. This is why the service
and then the new guest image must precede the app. For a missing key the
main checks current and former members and closes every outstanding
invitation for the key in one turn of the installer. Only then can the holder free that place and acknowledge the
cancellation to the broker. A machine that failed before it got an offer needs
no place freed. A replacement goes through the usual claim and invitation.

If main changes while the installer has claimed an offer, the empty guest
can use a fresh one sealed to its same boot key for the same setup. The
new main checks the provisional entry against the exact identity and the
original recovery commitment before returning membership. The guest keeps
one locally sealed secret across retries and retires it on activation.
There is no replacement of an adopted setup or transfer of work or credentials.

**Sleep and work.** The broker sets the idle window (60 minutes on boat). Idle means
that whole time without a running turn, queued
ready work, agent-started command or background job (including detached processes),
open terminal, active user view or wake/check due within two minutes. Passive lists,
including Work Queue copies and list subscriptions, leave the clock alone. The sandbox’s
Settings tabs take a quiet permit for each reading, releasing it before waiting for changes.
Storage keeps one until each disk or Git check ends. A process census overlapping such
a check waits for a clean sample before deciding whether the sandbox can sleep.
An internal read can delay a stop until it finishes. Building a project pack and sending each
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
Sending or starting work wakes it. A person opening something missing from the local
copy can request a wake. Browsing saved lists and restoring subscriptions are passive. The nearest box accepts a send in its [durable outbox](message-delivery.md#who-retries)
and requests a wake. Even when the relay [holds encrypted mail](../../relay/README.md),
keep the outbox entry until the owner acknowledges. Retry with the same operation ID.
A connected guest waiting to sleep can withdraw its drain on the next heartbeat
when a session start arrives. Only a paid broker reply allowing work after
withdrawal or a new authorized demand reopens admission. A start can wait up
to 90 seconds for that permission. Peer mail retries with the same call ID.
Subscription Ready includes sleep; connection readiness requires an authenticated
peer answering, not boat's running state. Target 10 seconds to connect (95% within
30 seconds, measured cold). Where the user acted, show “Waking Sandbox…”, after 15
seconds “Taking longer than usual…”, after 90 seconds (or a refused wake) “Couldn’t wake
Sandbox” with Try Again, retaining the queue; the Computers row says only “Waking…”.
Boxes supply these states; clients only draw them. Never Offline, away or asleep for
normal sleep (“Standby · wakes automatically” on its page); keep the cached transcript visible.

### Which requests start a sandbox

Use `ownership::Handle::before_work` before sending an immediate request. The first
caller reserves the wake before contacting custody. Other callers share its answer
and 90-second deadline, even when the caller that started it goes away. Each waits
for the features it needs and the two computers' admission to work. A refusal or
timeout ends the attempt. A new user request can try again. The existing relay and
account service coordinate different computers' demand for the same rental.

A saved send remains a reason to start its computer until delivery is settled.
The head of each letter or draft queue checks the same start reservation
for its recipient. A later send behind it contributes its publication number.
Both direct delivery and a small draft sent through HTTP custody require
a connected relay socket before asking for a start. A refusal leaves the draft held.
On reconnect and before another start the head checks for the owner’s sealed decision.
After a restart the sender recovers each later draft’s hold by ID before
offering its contents again. Only the head may request a start.
The sender asks again when due, without uploading a live hold again.
After a refusal or expiry, attempts are spaced by 1, 2, 5, 10, 20 and 40 minutes,
then an hour while work waits. A new send anywhere in the queue, an explicit
retry or fresh contact with the guest starts the sequence over. A restart
preserves the next attempt time. An empty queue has no retry timer.

| Path | Kind | Decision on standby |
| --- | --- | --- |
| Connect for work, direct desktop and paired requests | Action | Wakes before the direct call. Legacy Connect answers on acceptance |
| Open a file, terminal or missing conversation explicitly | Action | Wakes through Connect for work when no copy can answer |
| Conversation follow, location, queue and suggestions | Look | Never. The newest page uses its last copy, with a missing flag where needed |
| Mark a conversation or all listed turns read, optionally in one project | Action | Waits. Save each unread turn’s end here and mark it read immediately. Deliver only those exact turns when connected. A failed receipt never delays an action or scheduled job |
| Merged sessions and projects, session menu, hover actions | Look | Never. Offer Move to Project for an idle, unarchived standalone chat. Ask the first Delete question here |
| Confirm Delete or choose a project for a chat | Action | Wakes. Check the owner’s live question, asking again if it changed, or let it validate the selected project |
| Move destinations, move progress, receipts and notices | Look | Never. The nearest computer can list candidates for another source |
| Bot and standalone chat move questions, Remove Project preview | Look | Never. Use the kept names and ordinary wording. Cancelling uses no start |
| Confirm a move or choose a destination for a project session | Action | Wakes source for live checks and destination for transfer. Project options require the source’s files. The move journal owns recovery |
| Confirm Remove Project | Action | Wakes. Recheck the owner’s warnings and folder choice. Ask again when either changes |
| Projects to start in and placement polling | Look | Never. Use retained projects on standby |
| Retry or cancel a placement, choose which environment files to share | Action | Wakes. The owner has the placement and current files |
| Attachments and project transfer already in progress | Sync | Waits for presence. Continued transfers use existing progress |
| Session messages and submissions | Action | Wakes through encrypted custody for small drafts. Large drafts and files go directly to the returning guest. Keep each operation until the owner acknowledges it |
| Delivery outcomes, owner snapshots and receipt checks | Look or sync | Never start a fresh wake. Retain the existing receipt or operation |
| Send a new agent letter | Action | Wakes from the letter outbox once the relay is available. Earlier releases’ queued letters follow the same rule |
| Send a message with files the guest must collect | Action | Wakes through the shared delay. A later send counts even behind a waiting attachment |
| Agent conversation reads, letter notices, read receipts and replies | Look or sync | Never. A pending letter waits for delivery |
| Start or resume an agent session | Action | Wakes the chosen owner. Searching for an unknown owner never wakes every computer |
| Agent session, model, project, bot, settings, computer and move status reads | Look | Never. Use known listings and say what is missing |
| Agent stop, stop all, switch model, compact, answer by ask ID | Action | Waits where the call can be kept. An answer without an ID requires a live call. Only a known destination can wake |
| Bot name, appearance, personality, job line, model, effort and deletion via nearest | Action | Waits in held edits. A guest checks pending bot IDs before running their jobs. The guest waits at most ten seconds for a check. An answer defers that bot and its conversation for one round. Settling the edit triggers a fresh check for overdue work. Otherwise the next round checks again after a minute. The deferred work does not keep the rental awake |
| Create a bot, edit memory or job text with a base, agent changes with approval or Undo | Action | Wakes. These need live owner validation or revision checks |
| Requested creation or job replacement and its Undo | Action | Wakes the owner for the change. Looking up the outcome of an earlier request never starts it |
| Work Queue changes on main, shared settings, bot pins | Action | Waits through the existing queue or setup replication |
| Session management, archive, queue and wake-up changes | Action | Wakes for direct owner writes including cancellations |
| Work Queue summary, attachment discovery and archived lists | Look | Never. Use saved copies where available |
| Its page in Settings | Look | Never. The app shows what each tab last said, kept on its device ([formats](stored-formats.md)). A tab it never read has one Wake button, which is an action |
| Per-computer accounts, Marketplace writes and sign-in | Action | Wakes on the immediate lane. Sign-in status and automatic checks never wake |
| Library list and outputs, Vault activity and Marketplace browsing | Look | Never. Report missing copies separately |
| Hide a Library item, change a single-holder Vault item or copy a token | Action | Wakes when the holder is required. Secrets stay on the existing protected lane |
| Shared Vault, setup lists, library and search copies, group chat replication | Sync | Waits for presence |
| Account plan mirror, update checks, handover, grants, renewal and fleet status | Maintenance | Never |
| Insights, account hours, limits and refresh | Look or sync | Never. The guest offers its final usage before stopping |

Delaying additional owner writes would require a durable operation ID, the
revision or permission the user acted on, an owner receipt, and ordering against
the owner's next work. The immediate lanes have no such general outbox.

**Scheduled work.** The account service holds each rental's next UTC wake/check
deadline and revision, not the instructions; the box's `kuvo_work::wakes` owns routines,
time zones and firing. Mirror every mutation durably, including cancellation/move
(fence old owners); require acknowledgement before stop. Wake two minutes ahead,
hold the due request until the box acknowledges firing or a replacement revision;
reconcile overdue occurrences by stable ID and existing missed-run rules. Use service
UTC and synchronized guest clocks, monotonic idle/lease timers; warn above 30 seconds
skew and stay awake until synchronized. Watches check on their own computer:
minute-cadence watches and frequent routines keep it warm, not a start every minute.

**Disk.** Stopping preserves disk. Don't rely on RAM. The service briefly wakes stopped
machines to refresh disk retention. There is no second backup. Losing the disk can lose
uncommitted work. Never substitute a blank machine under the same identity.
See [the broker's rules](../../account/README.md#the-brokers-routes).

**Cost and failures.** One in-flight start per rental; coalesce wakes, reserve capacity
for paid users and retry at boat's retry time with bounded backoff and jitter.
boat's alarms (wallet, refused creates, start windows and spend) pause new rentals at
boat early; with another provider set up (`account/src/providers.ts`), new rentals go
there, and sales pause only when every provider is paused. A create refused in a way trying again
won't change (the key's scopes, a setting) stops: the rental is failed with its reason, boat is
paused, the admin is mailed, and the app says it couldn't be made and that Kuvo has been told. A
paid one's plan ends at once and its payment is refunded through Creem by itself (the app says so
once Creem confirms it); a granted one is tried again when the account service restarts. Any other
call boat refuses for good pauses boat too, and the admin is mailed what was refused. Paid ones that can't be made for two different accounts within a day pause every provider until the admin ends it (a run of failures: `checkFailureRun` in `account/src/pauses.ts`). Keep the machine and account keys separate
(`BOAT_API_KEY` and `BOAT_ACCOUNT_KEY`). See [rental settings](../../account/README.md#rented-computers-on-boatdev).

For a rental, `subscriptions.period_end` is the latest end confirmed by a settled
payment or an active subscription. Only a reversal cuts it short. The dates
on an unpaid invoice or a scheduled cancellation cannot extend it. Work stops
at the last confirmed boundary while the account service checks again.

`diskDecision` in `account/src/rental-term.ts` controls retention. The three
export days start at the first observed end with a known machine, a confirmed
stop and a usable export manifest. Only that instant goes in `rentals.ended_at`.
A renewal withdraws the offer. After the window there is a further day before
a fresh billing check can authorize deletion. A main computer can be held for
handover for up to seven days after the window. Neither a refund nor an
administrative revoke bypasses retention.

When a handover wake is refused, the returning computer checks the rental again. Only a fresh
`phase=deleted` for the same joined computer and setup lets it try to claim that expired lease.
Revocation can precede deletion. A renewal or a change of holder invalidates the check.
For the same expired grant the returning computer waits 2, 4, 8, 16 and then
30 minutes between wake attempts. A different grant gets an immediate first attempt.
The relay must grant the claim before the returning computer signs the next setup number.

`confirmRentalEnd` reads the subscription, settled transactions and outstanding
replacement checkouts. Grants have local billing records. Canceling one unit
requires evidence that the remaining bill covers only its siblings or has ended.
A queued read vetoes the decision. Rechecking the disk and writing the removal
intent happen in the same transaction on the billing queue. A machine read
must show that ID canceled, or a missing-ID response must agree with a complete,
consistent list. Unresolved checks survive restart in `rental_checks`. Retries
back off to six hours, with one operator alert after 14 days per unresolved case.

`rentals.erase_requested` distinguishes a local decision (1) from a provider
operation accepted for this machine (2). Both block work. A renewal can still
cover the first case. The broker inspects the exact machine and withdraws the
local decision if the machine is present and stable. If coverage has ended,
the usual retention and billing checks apply again. After acceptance, the broker
only checks for completion. A renewal that can no longer be served goes through
the unmatched-payment checks, including operator review of any refund.

**Export Data.** The service asks for the latest completed snapshot of the stopped
machine. Only the signed-in holder of the buying setup gets the sealed download's
opening information, in a non-cacheable `chunks-v2` response. An older reader gets
an update-required response. The service neither saves the response nor downloads
the disk. The inventory and chunk addresses use the same storage allowlist.
The signed inventory path must match the object name. If the list is still
being built, the service retries the same snapshot.

The computer running the app asks the holder for that list over authenticated peer mail
when both advertise `rental.export.peer`. A request names only the setup, rental, request
ID and, on renewal, the digest of the original list without addresses or lifetime. The
holder checks the requester against current membership and rental records before it
asks and before sending each part. Replies are consumed in memory. A matching renewal
returns only the signed addresses and lifetime. The sign-in stays with the holder.

On the computer running the app `rental_export/layers.rs` reads the signed JSON.zst inventory
and selects only paths beneath `__system__/home/kuvo/`. The inventory names the
source of each final path. The storage ID after `/snapshots/` in each chunk's
`r2Key` is the source ID, including for inherited image files. The clone's snapshot
ID may differ. Each ASCENC1 frame must authenticate under the matching layer key
and `snapshot-frame:<source ID>`. The transport digest covers the original chunk.
Without seals the same checks on the chain, digests and inventory still apply.

The computer fetches up to three chunks of a layer at once into anonymous files
and joins them in order. Only the chunk being appended takes space twice.
It checks space for that scratch work, the full tar and the destination copy.
It never extracts guest paths locally. A transient download failure retries
that object once. Expired links are replaced only for the same inventory object,
layer identities, keys and chunk digests. Logs identify the failing step without
names or addresses.

Both passes use `layers/member.rs` to read logical names, sizes and contents.
For PAX sparse 1.0, 0.1, 0.0 and old GNU sparse files, the buyer validates the
extent map and streams zeros into holes. Each file must fit its full size in the
inventory. Hard links recover their contents from the same layer even if the
original was deleted or replaced. A missing layer, duplicate version, cut tar or
failed integrity check stops the export. A missing file in a complete layer or
an invalid sparse map with an intact entry boundary goes in the archive's list
of skipped files alongside pipes and links outside home. Absolute links under
`/home/kuvo` become relative to the link's parent and must still pass the
home boundary check. The saved status counts only missing file contents.
There is no independent
inventory digest in the provider's response. The signed inventory is authoritative
for deletions, which have no markers inside the individual tar files.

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
the installed channel immediately and refreshes stale announcements. Keep rescue independent of cron
inside the rental service. Checks and downloads leave the idle clock alone. Follow
[trial and rollback](updates-unstoppable.md). See the [template and acceptance
checks](../../account/README.md#the-template) before changing the installed release.

**To confirm with boat before sales:** stopped-disk retention/refresh and snapshot restore,
extra-start charges and quotas ([limits](https://docs.boat.dev/limits)), and host-enforced tenant
isolation.
