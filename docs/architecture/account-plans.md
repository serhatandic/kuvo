# Kuvo Account and rented computers

The desktop app calls its own computer, never the account service. It may be signed out: personal use
does not require an account. The accepted main computer normally keeps the sign-in.
If it is a rental or has announced that it lacks `account.plans`, the first capable personal
computer by key takes its place. An online change of owner transfers the session by encrypted
peer mail and the source keeps it until the destination acknowledges saving it.
Checkout places have a [separate delivery receipt](stored-formats.md#rental-enrollment-during-account-handover).
When both computers support it, the same mail can carry the remaining places
with their original counts and deadlines, the invited public keys and names
and any removal still due. An older buyer sends them when it updates, even
after its sign-in moved. If main changes with a delivery unanswered, the
buyer checks the original recipient's decision before redirecting a purchase.
A lost receipt or running an earlier version cannot reopen a spent place.
Only the time remaining on an open checkout's usual session checks follows it.
Until then the new main may answer a session read through the old main. If the
old main goes offline before sending the session, the transfer needs it to return.

When that computer is away, Settings › Account names it from the roster and offers Sign In.
The offer appears as soon as the relay confirms it could not deliver this
`me` request and Computers still shows the holder away. An earlier message's
failure, a saved absence, a slow reply or a service error leaves the account
unconfirmed. A missing reply to `me` gets one repeat
while the same holder is still responsible. Its own first plan announcement
can arrive before the reply without invalidating it.
The box uses the service's setup-scoped digest of a computer key to find the holder among
accepted members. This is a routing hint only. It authorizes neither a transfer nor a purchase.
An older session can be located by the last signed-in snapshot and registers on its next
authenticated `me` read. No credential appears in an app reply or a Computers announcement.

The email-code sheet uses the usual start and verify routes. The local box marks the challenge
for recovery so a change of main cannot turn verification into sign-up. It saves a random
replacement token in its private setup file before asking the service to switch sessions.
Only after code verification for the same mailbox does the service retire the old session
and insert the new one in a single transaction. A partial unique index permits one active
session per setup. A failed code leaves the original valid. After a lost reply the saved token
works with `me` to recover the new session ID. Recovery requires an active session already bound
to the setup. A legacy holder must first register through an authenticated `me` read.
An email code alone cannot establish which setup owns a legacy session.

The computer where the person signed in again stays the holder across changes of main.
Other members route account calls to it. On return the old computer checks its credential
with the service and drops a retired copy on `signed_out`. A failed read keeps the credential.
Queued plan changes and cancellations check the requesting session immediately before
each payment service call. A purchase is never replayed. A rented computer can neither recover nor accept a session.
Deploy the account service migration and routes before enabling recovery on desktops.

A stamped release talks to `https://api.kuvo.run`. Other builds stay disconnected by default.
A scratch home can use a loopback service (`http://127.0.0.1` only) named by
`KUVO_TEST_ACCOUNT_URL`. See [live service controls](../testing.md#isolate-each-run). Sandboxes and the work licence are sold apart. While sandbox sales are paused (`sales: paused` in
availability), clients show their prices as not on sale yet and keep the waitlist. Whether the licence
can be bought depends on `licence.onSale` alone. With older services, require open sandbox
sales and treat an absent `licence.available` as true (`Availability::licence_available`).

## App routes

All paths below are relative to `kuvo/account/`. Require `account.plans` in `kuvo/info`. Use the
authenticated desktop transport, not the agent's tools. POST JSON for routes with inputs. Successful
204 replies have no body. Other replies are JSON; errors have `reason` (the account service's code),
`message`, and where applicable `retryAfterSeconds` and `attemptsLeft`. A 503 is not a sign-out.
On `me`, `holder_away` supplies a neutral row with `title`, `message` and `action {label,route}`
for the existing sign-in sheet.
The service may add fields: the box drops those its route doesn't list and checks the rest, so a
known field that is missing or of another type is still a 503. New values are lenient only here
(`LENIENT` in `account_plans.rs`): a plan in availability's `plans` with an id or currency the box
doesn't know is left out; a sandbox `state` it doesn't know becomes `starting`, and an unknown
`pendingPlan` or `pendingBilling` null, and a word in `changes` `sold_out` (in subscriptions, change and cancel). A subscription is never
left out, so any other new value in one, and every other new value (a hold's `state`, `sales`), is
still a 503.

| Method / path | Request | Success |
|---|---|---|
| GET availability | — | 200: `sales: open / paused`, `plans[]` (id, name, units, currency, monthlyCents, yearlyCents, available, includesLicence; optional cpus, memoryGb, diskGb, and the words Plans shows: pitch, points[], note, recommended), `licence` (name, currency, monthlyCents, yearlyCents; optional available, onSale), optional sandboxLimit |
| POST signin/start | email, optional idempotencyKey (stable across retry of the same send) | 202: challengeId, expiresAt, resendAt |
| POST signin/verify | challengeId, code (8 characters) | 200: account {id,email,created?}, sessionId; never token |
| GET me | — | 200: account {id,email} and sessionId; both null if signed out |
| GET sessions | — | 200: sessions[] {id,label,createdAt,lastUsedAt,current} |
| DELETE sessions/:id | — | 204; revoking current session signs the setup out |
| POST holds | plan, billing | 201: id, plan, billing, units, expiresAt, checkoutUrl, optional state, reservation {state (held / ended / none), secondsLeft?, room} |
| GET holds/:id | sandbox hold id or licence requestId | 200: id, state (pending / paid / declined / cancelled / expired), optional reservation (as above; while pending). One that was charged is `paid` even while its sandbox waits for sales to reopen; unpaid ones, a licence's too, end after an hour. Count down from `secondsLeft` with a clock that only runs forward, never from `expiresAt`: the computer's date may be off. `askHeard: true` on a paid one: the account's first purchase, not answered for yet |
| DELETE holds/:id | hold id or licence requestId | 204 |
| POST holds/:id/heard | answer (assistant / search / x / youtube / github / friend / other), optional words (60 characters, with other) | 204 at once: how they heard about Kuvo. The box sends it on, again for about 40 minutes where the service can't be reached, then lets it go (kept nowhere). From a computer that doesn't hold the account it goes through the one that does, like every account call: one mail of under 1 KB there and one back. The service keeps totals alone (`account/src/heard.ts`) |
| GET subscriptions | — | 200: subscriptions[] (see below) |
| POST subscriptions/:id/change | billing and plan for a sandbox; omit plan for a licence; `sandboxes[]`, the ids of all that go on, where it bills several (an older main computer refuses the field) | 200: updated subscription. 409 `several_sandboxes` where several go on and not all are named |
| POST subscriptions/:id/cancel | — | 200: updated subscription; a scheduled cancellation remains until period end. 409 `several_sandboxes` while several it bills still run, also ones cancelled by themselves: an older app offers it on those too, and would end the others |
| POST subscriptions/:id/sandboxes/:sandbox/cancel | — | 200: updated subscription, that sandbox with `endsAt` and the others going on; the last one cancels the subscription |
| POST billing/portal | — | 200: url |
| GET licence | — | 200: active, via (subscription / plan / null), subscriptionId (string or null) |
| POST licence/checkout | billing | 201: requestId, checkoutUrl |
| POST waitlist | plan; when signed out, email and turnstileToken from the browser human check | 202: joined |
| DELETE waitlist | — | 204 |

Small, Medium and Large keep the IDs `starter`, `pro` and `max` respectively. Read the display
name, size and price from availability. Billing is `monthly` or `yearly`. Prices are USD cents before
tax. Dates from the service are ISO strings.
Open checkout and portal URLs in the browser; do not send payment details to Kuvo. Poll checkout
status by id after opening, including when the browser returns. Polling does not itself make a
purchase. Cancellation of a checkout is not cancellation of a subscription.

A subscription has `id`, `kind: sandbox / licence`, `status` (the billing subscription status),
`billing`, `periodEnd` (ISO date or null), and `sandbox` (object or null). The sandbox object is
`{id,plan,billing,state,pendingPlan,pendingBilling,overCapacity,name?,computerKey?,region?,cpus?,
memoryGb?,diskGb?,endsAt?}`. Pending plan/billing may be null. `endsAt` (ISO or null) says when paid
access ends for a sandbox canceled individually or still running on a canceled subscription.
The buyer sees when it stops, with no renewal or Cancel action. `sandboxes`
lists every one a subscription bills, and `sandbox` is the first that goes on. `changes?` says of each other
size whether the plan can be changed to it now (`room`, `sold_out`, `sales_paused`), counting only the units it
adds; without it (an older service) Plans goes by availability. A sandbox's `cancel.only` says to ask the sandbox's own
route, set while another its subscription bills still runs; else the subscription's is asked, which an older service knows too. Lifecycle states are `starting`, `ready`,
`failed`, `renewal_failed`, `paused`, `ended` (the real service's legacy `live` is also accepted).
A sandbox upgrade to more units on the same billing period takes effect immediately and Creem
charges the prorated difference. A smaller plan or any switch between monthly and yearly takes
effect at the next renewal, with no charge or partial refund now. Until renewal, `sandbox.plan`
and `sandbox.billing` are the effective plan and period, and `pendingPlan` and `pendingBilling`
both identify the scheduled target (even if only the billing period changes). Subscription-level
`billing` may already describe that target. At renewal both pending fields become null as the
sandbox's effective plan changes. The service is the authority; the box forwards its fields on
the change response and subscription reads. The owner and requesting computer update any known
Computers rental from the accepted change immediately, including if the next list read fails;
other computers ask for the current rows when the holder's fingerprint changes.

The holder asks for `Kuvo-Plan-Revision` during its existing session check. It keeps
the service answer in memory and reads the list when the revision differs or the
answer is missing. Opening Plans reads the list and prices once each because the
revision excludes room to upgrade. Computers refreshes prices on demand after ten
minutes. A pending checkout or a rental getting ready uses the five-second check.
At rest, including the wait for deletion after export, the check runs every five
minutes and on reconnection or wake. Before answering a member from memory the
holder revalidates a session last checked more than a minute ago. The check
counts only when the account and revision match the saved answer or the new
list arrives. A failed read leaves the rows visible and the check due.

The installer follows starting rentals. While waiting for the setup main to
issue or close an invitation, the holder releases the account lock. When
it gets a reply it checks the setup, term, holder, session and purchase again.
If the main cannot answer, the holder spaces out its attempts for that rental,
up to five minutes apart. A new main can invite the same key immediately. A failed attempt can
give its place back only after the main closes its invitations and checks that
the computer never activated, even after the offer expires. The main records
an unactivated retirement alongside the signed place tag. A lost delivery
receipt can delay the purchase while its recipient is away, but the sign-in
can still move. A retired recipient cannot spend a place a second time.
The holder waits for activation before confirming the join. For an older guest
that started without an activation reply, the main can finish activation on
hearing directly from the enrolled resident. Without proof the disk stays
with that guest. After a day the account service alerts the admin once for
each paid sandbox still waiting, even if the buyer never returned.

Ready and sleeping rentals need no individual reads. After a plan ends and its export window closes, the holder checks for
`revoke`. Provider acceptance changes the session revision even when the list looks
the same. The holder records that final answer beside the checkout and retries local
removal of an invited member without asking about that disk again.

The holder advertises only `planHint` to peers supporting `line.plan-hint`.
Signed out is `-`. Signed in is a fingerprint of the account ID and Computers rows.
No clock or ownership generation orders the fingerprints. When it differs, a member
requests the rows through the usual account call and stores the fingerprint from
that answer with them. A failed lookup leaves the member looking for its holder.
Replies from a replaced holder are discarded. Confirmed sleep is kept with the
account cache, separately for each rented computer. A restart can show it before
the next check. The saved list alone still carries no fingerprint when a sleep
reading was separated from it. A session check alone cannot erase the saved rows.
A computer with no app open still needs the rows to route work and
recognize standby. Older holders still receive the existing periodic subscription calls.

A licence included with a sandbox names that subscription by `subscriptionId`; find the sandbox
name in the subscription list. A live Medium or Large includes the work licence; Small doesn't, except one
bought while it did, until its plan changes. A plan moving to Small keeps it until the move. Once
Creem confirms a payment for a plan with the licence, the account service schedules a separate licence to end at its paid-through
date if the sandbox renews or its scheduled end reaches the licence renewal. If the person
reactivates that licence in the portal, the service leaves its renewals alone, until they buy or change to another plan with the licence. The minute job
retries pending requests and checks coverage again just before sending each cancellation. Once
Creem confirms cancellation, the account reports the sandbox as the licence source. If the
sandbox ends first, the separate licence still covers the rest of its paid period.

## Computers

`GET kuvo/computers` and the NDJSON `GET kuvo/computers/events` have the same shape. One list,
`computers`, includes sandboxes. Do not make a separate Sandboxes group.

| Field | Meaning |
|---|---|
| computers[].key, name, here | Stable computer key and display name; here is present and true for the computer answering. Not-yet-enrolled rentals use `sandbox:<id>` as a stable placeholder and are not valid targets for peer routes. |
| computers[].systemType | mac / linux / windows / unknown; no inference from the historical Mac/Machine kind in a client |
| computers[].system | optional detailed OS name/version for Details |
| computers[].reach, lastSeen | connected / connecting / away; optional lastSeen in Unix milliseconds for away |
| computers[].sandbox | absent on ordinary computers; subscription sandbox fields above, plus subscriptionId, renews (ISO date or null), status (billing status). The plan tag uses the title from `grant` or `planLine`. |
| computers[].sandbox (said by the box) | optional `exportUntil` and `granted` from the service; `standby {words}` while stopped idle; `line {words, short?, tone}` (ended, or its export under way); `banner {title, deletesAt, fileName, exportLabel?, exportNote?, resubscribeLabel?, heading?}` while an ended plan's data can be exported; `export {state, words, short, doneBytes, totalBytes?, path?, cancelLabel?, retryLabel?, revealLabel?}`; `grant {title, words}` for a granted plan (no Change or Cancel). Clients draw these words as they are (PROTOCOL.md, "Rented computers"). A new rental is named "Sandbox", then "Sandbox 2"…, by the main before it joins. |
| computers[].working, atWork | count of active work and openable rows (id = session id, title, project, bot display name if applicable, optional botId for the bot's own conversation, agent display name, since in ms when first observed at work, waiting=true if its computer is away). The last known work may be shown as Waiting when away even when its active count is zero. |
| computers[].actions | existing computer actions; for a rental, cancellation goes to the subscription route instead of the generic Remove. |
| mainComputer | key of the accepted main computer, optional before setup |
| setupUpdate | single setup-wide state (up-to-date / ready / updating / needs-attention / unknown), optional version, away[] and behind[] {key,name}. Rust also supplies optional reason (the current setup explanation, if shown), and behindReasons (computer key to reason, including catch-up once another computer has switched). For older clients the raw fleetUpdate and per-row version/update fields remain; the new Computers screen must not display per-computer versions. |
| offerSandbox | whether the account is known to have no rental and work is waiting on an away computer; false when that is not known. |

The account service's stable sandbox id is separate from the enrolled computer's key. A paid
sandbox can appear as getting ready before it pairs. The main computer names it as soon as it's in
an answer from the account service, and says the key it invited it with once it has. Both are in the
subscriptions it answers for every computer, so each lists it by that name from the start, and as one
row while it joins. A computer uses that key only once it has it among the setup's computers. The
existing computer row then gains the metadata (no duplicate row). Keep selection by sandbox.id or subscriptionId across that key replacement. A ready sandbox without a reachable
pairing still has reach connecting; lifecycle and reach are deliberately separate facts. Refreshing
the subscription snapshot does not hold up the ordinary local/peer inventory, and transient account
failures retain its last successful value. A device that is signed out does not cause an automatic
purchase or a request to sign in.

## Tests

`protocol/conformance/account-plans.test.mjs` runs against a local stand-in account service (the
fixture supplies the loopback URL); it provisions and pays only when a scenario advances its
fixture. Recovery tests also run the real service locally with scratch SQLite and a test mailbox, so no card, real account or live provisioning is involved. Set
`KUVO_TEST_OLDER_ACCOUNT_BOX` to a previously built resident that does not advertise
`account.plans` to also test fallback ownership and transfer on its upgrade. The new routes are
optional on old Computers answers.
