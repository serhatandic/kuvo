# Kuvo Account and rented computers

The desktop app calls its own computer, never the account service. It may be signed out: personal use
does not require an account. The account owner is the accepted main computer, or, when that main has
announced that it lacks `account.plans`, the first capable computer by key. A missing or away main is
not mistaken for an older one. Sign-in and paid changes have one owner, not one session per app.
The credential is kept in the owner's private setup-scoped file. An online change of owner transfers
that credential over authenticated encrypted computer-to-computer mail. If the previous owner is away, an uncertain new sign-in waits rather than creating a second account. Neither a client response nor
a normal Computers announcement includes it.

A release resident talks to the live service at `https://api.kuvo.run`. A debug resident talks to
nothing, except a loopback service (`http://127.0.0.1` only) named by `KUVO_TEST_ACCOUNT_URL` from a
scratch home. While the service's sales are paused (`sales: paused` in availability), nothing can be
bought, the licence included; clients show the prices as not on sale yet and keep the waitlist. The account routes are implemented by the Rust resident only;
the TypeScript implementation remains unchanged.

## App routes

All paths below are relative to `kuvo/account/`. Require `account.plans` in `kuvo/info`. Use the
authenticated desktop transport, not the agent's tools. POST JSON for routes with inputs. Successful
204 replies have no body. Other replies are JSON; errors have `reason` (the account service's code),
`message`, and where applicable `retryAfterSeconds` and `attemptsLeft`. A 503 is not a sign-out.
The service may add fields: the box drops those its route doesn't list and checks the rest, so a
known field that is missing or of another type is still a 503. New values are lenient only here
(`LENIENT` in `account_plans.rs`): a plan in availability's `plans` with an id or currency the box
doesn't know is left out; a sandbox `state` it doesn't know becomes `starting`, and an unknown
`pendingPlan` or `pendingBilling` null (in subscriptions, change and cancel). A subscription is never
left out, so any other new value in one, and every other new value (a hold's `state`, `sales`), is
still a 503.

| Method / path | Request | Success |
|---|---|---|
| GET availability | — | 200: `sales: open / paused`, `plans[]` (id, name, units, currency, monthlyCents, yearlyCents, available, includesLicence; optional cpus, memoryGb, diskGb, launchPrice, and the words Plans shows: pitch, points[], note, recommended), `licence` (name, currency, monthlyCents, yearlyCents; optional launchPrice, available), optional sandboxLimit |
| POST signin/start | email, optional idempotencyKey (stable across retry of the same send) | 202: challengeId, expiresAt, resendAt |
| POST signin/verify | challengeId, code (8 characters) | 200: account {id,email,created?}, sessionId; never token |
| GET me | — | 200: account {id,email} and sessionId; both null if signed out |
| GET sessions | — | 200: sessions[] {id,label,createdAt,lastUsedAt,current} |
| DELETE sessions/:id | — | 204; revoking current session signs the setup out |
| POST holds | plan, billing | 201: id, plan, billing, units, expiresAt, checkoutUrl, optional state |
| GET holds/:id | sandbox hold id or licence requestId | 200: id, state (pending / paid / declined / cancelled / expired) |
| DELETE holds/:id | hold id or licence requestId | 204 |
| GET subscriptions | — | 200: subscriptions[] (see below) |
| POST subscriptions/:id/change | billing and plan for a sandbox; omit plan for a licence | 200: updated subscription |
| POST subscriptions/:id/cancel | — | 200: updated subscription; a scheduled cancellation remains until period end |
| POST billing/portal | — | 200: url |
| GET licence | — | 200: active, via (subscription / plan / null), subscriptionId (string or null) |
| POST licence/checkout | billing | 201: requestId, checkoutUrl |
| POST waitlist | plan; when signed out, email and turnstileToken from the browser human check | 202: joined |
| DELETE waitlist | — | 204 |

Plan IDs: `starter`, `pro`, `max`. Billing: `monthly`, `yearly`. Prices are USD cents before
tax; use availability, not hard-coded size or price values. Dates from the service are ISO strings.
Open checkout and portal URLs in the browser; do not send payment details to Kuvo. Poll checkout
status by id after opening, including when the browser returns. Polling does not itself make a
purchase. Cancellation of a checkout is not cancellation of a subscription.

A subscription has `id`, `kind: sandbox / licence`, `status` (the billing subscription status),
`billing`, `periodEnd` (ISO date or null), and `sandbox` (object or null). The sandbox object is
`{id,plan,billing,state,pendingPlan,pendingBilling,overCapacity,name?,computerKey?,region?,cpus?,
memoryGb?,diskGb?}`. Pending plan/billing may be null. Lifecycle states are `starting`, `ready`,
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
other computers get the scheduled fields on their next successful subscription refresh.

A licence included with a sandbox names that subscription by `subscriptionId`; find the sandbox
name in the subscription list. A previously bought separate licence ends when Pro or Max is actually
paid, not when checkout is opened. The payment service must make that transition; the client never
cancels the existing licence itself.

## Computers

`GET kuvo/computers` and the NDJSON `GET kuvo/computers/events` have the same shape. One list,
`computers`, includes sandboxes. Do not make a separate Sandboxes group.

| Field | Meaning |
|---|---|
| computers[].key, name, here | Stable computer key and display name; here is present and true for the computer answering. Not-yet-enrolled rentals use `sandbox:<id>` as a stable placeholder and are not valid targets for peer routes. |
| computers[].systemType | mac / linux / windows / unknown; no inference from the historical Mac/Machine kind in a client |
| computers[].system | optional detailed OS name/version for Details |
| computers[].reach, lastSeen | connected / connecting / away; optional lastSeen in Unix milliseconds for away |
| computers[].sandbox | absent on ordinary computers; subscription sandbox fields above, plus subscriptionId, renews (ISO date or null), status (billing status). The plan tag comes from plan. |
| computers[].sandbox (said by the box) | optional `exportUntil` and `granted` from the service; `standby {words}` while stopped idle; `line {words, short?, tone}` (ended, or its export under way); `banner {title, deletesAt, fileName, exportLabel?, exportNote?, resubscribeLabel?, heading?}` while an ended plan's data can be exported; `export {state, words, short, doneBytes, totalBytes?, path?, cancelLabel?, retryLabel?, revealLabel?}`; `grant {title, words}` for a granted plan (no Change or Cancel). Clients draw these words as they are (PROTOCOL.md, "Rented computers"). A new rental is named "Sandbox", then "Sandbox 2"…, by the main before it joins. |
| computers[].working, atWork | count of active work and openable rows (id = session id, title, project, bot display name if applicable, optional botId for the bot's own conversation, agent display name, since in ms when first observed at work, waiting=true if its computer is away). The last known work may be shown as Waiting when away even when its active count is zero. |
| computers[].actions | existing computer actions; for a rental, cancellation goes to the subscription route instead of the generic Remove. |
| mainComputer | key of the accepted main computer, optional before setup |
| setupUpdate | single setup-wide state (up-to-date / ready / updating / needs-attention / unknown), optional version, away[] and behind[] {key,name}. Rust also supplies optional reason (the current setup explanation, if shown), and behindReasons (computer key to reason, including catch-up once another computer has switched). For older clients the raw fleetUpdate and per-row version/update fields remain; the new Computers screen must not display per-computer versions. |
| offerSandbox | whether the account is known to have no rental and work is waiting on an away computer; false when that is not known. |

The account service's stable sandbox id is separate from the enrolled computer's key. A paid
sandbox can appear as getting ready before it pairs; after its reported computerKey is known, the
existing computer row gains the metadata (no duplicate row). Keep selection by sandbox.id or subscriptionId across that key replacement. A ready sandbox without a reachable
pairing still has reach connecting; lifecycle and reach are deliberately separate facts. Refreshing
the subscription snapshot does not hold up the ordinary local/peer inventory, and transient account
failures retain its last successful value. A device that is signed out does not cause an automatic
purchase or a request to sign in.

## Service work to wire later

The current `account/src/app.ts` supplies the existing sign-in, sessions, availability, holds
creation/release, subscriptions, portal, licence and waitlist routes. The stand-in supplies the
additional agreed fields/behaviours needed by the selected screens:

- availability's sizes and sandboxLimit, and subscription name, region, computerKey and lifecycle;
- GET /v1/holds/:id for checkout status, including a licence checkout's requestId, and cancellation of
  that pending licence checkout;
- cancelling the separately paid work licence once an included plan has been paid;
- provisioning/joining, actual compute sizes, renewal failure and pausing, and checkout browser-return
  wiring.

The stand-in provisions and pays only when a scenario explicitly advances its fixture. No card,
real account or live provisioning is involved.

## Scenario proof

Build the resident and run the local account scenario (the fixture supplies the loopback URL):

```sh
scripts/cargo-box.sh build -p kuvo-box
KUVO_BOX_BIN=box/target/debug/kuvo-box scripts/heavy.sh box node --test protocol/conformance/account-plans.test.mjs
```

Set `KUVO_TEST_OLDER_ACCOUNT_BOX` to a previously built Rust resident that does not advertise
`account.plans` to additionally test fallback ownership and transfer on its upgrade. The new routes
are deliberately not added to the frozen TypeScript resident; the shared shape additions are
optional on old Computers answers.
