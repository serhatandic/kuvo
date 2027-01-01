# Kuvo Account

Run the account service beside the relay. One Node process uses one SQLite database.
The [owner panel](owner-panel.md) controls new rentals and work licences independently.
Both start closed. See [plans](src/plans.ts) for prices, sizes and which include a licence.
Keep an existing Small plan's `licence_kept` when checking entitlement.

For clients, see [routes](#routes) and [how the box handles plans](../docs/architecture/account-plans.md).
For operators, see [deployment](#deploy-it-beside-the-relay), [backups](#backups),
[release email](#the-release-email) and [rented computers](#rented-computers-on-boatdev).

Where rented computers come from is a seam (`src/providers.ts`): each provider is one file (boat's
is `src/boat.ts`) and one line in `src/adapters.ts`; rentals and billing see only its normalized
states, errors and capabilities (can it sleep, does it have a lease, must a stopped disk be
refreshed, can it change size, can it export). Every hold names the provider its rental will be
made at: the first one, in that list's order, that isn't paused.

Keep paid rentals off until the broker and provider settings are valid, `BOAT_LIVE=1`
and the acceptance below passes. The owner can test with a grant while paid rentals
are off. [Work licences can open first](#switching-creem-from-test-to-live).

## Run it locally

Node 24 or later; no dependencies to run, TypeScript only to typecheck.

```sh
cd account
npm ci                 # TypeScript and Node types for npm run typecheck
cp .env.example .env   # then fill in SIGNIN_SECRET, ADMIN_KEY and the Creem values
HOST=127.0.0.1 npm run dev  # http://127.0.0.1:8791
```

Everything stays in this folder (`data/`, `backups/`, `.env`, all git-ignored). Locally the
client's address is the socket's; set `TRUST_PROXY=1` only behind nginx.

## Test it

```sh
npm test               # every scenario, through HTTP, each on a fresh SQLite file in a temp folder
npm run typecheck
```

The tests start the real server on a local port with a clock they move, a mail catcher, and a
fake Creem (`test/fake-creem.ts`) on another port that speaks Creem's API and sends events made
from Creem's documented webhook samples (`test/creem-samples/`). The real Creem client talks to
it; nothing reaches Creem. The backup test needs [age](https://age-encryption.org) on `PATH` (or
`AGE_BIN=/path/to/age`, with `age-keygen` beside it) and is skipped without it.

## Settings

From the environment (`.env`; see `.env.example`). A missing or weak required value normally stops the service at
start, with every problem listed. Missing or invalid rental settings (`RENTAL_*`, `BOAT_*`) turn rentals or the
affected provider off ([below](#rented-computers-on-boatdev)). With an empty or placeholder Creem webhook secret,
the service rejects all webhook events. The owner can still sign in to see why nothing can be sold.

| Name | What |
|---|---|
| `SIGNIN_SECRET` | Keys the HMACs of codes, IPs and rate-limit subjects. At least 32 characters |
| `ADMIN_KEY` | The admin API's bearer key. At least 32 characters |
| `PUBLIC_BASE_URL` | Where the service is reached (`https://api.kuvo.run`); links in mail use it |
| `ADMIN_EMAIL` | Gets alerts. Optional |
| `FEEDBACK_TO` | One recipient for private feedback. Requires `MAILER=resend` or `MAILER=ses`. Unset leaves the endpoint unavailable and the draft on the sender’s computer. |
| `MAILER`, `MAIL_FROM` | `console` (local: prints mail), `resend` or `ses`. Keep `Kuvo <no-reply@mail.kuvo.run>` for either provider |
| `SIGNIN_BACKUP_MAILER` | Optional second sender for sign-in codes only. Leave empty (default), or use `resend` or `ses`, different from `MAILER` |
| `RESEND_API_KEY` | Required when either sender is `resend` |
| `SES_REGION`, `SES_ACCESS_KEY_ID`, `SES_SECRET_ACCESS_KEY` | Required when either sender is `ses`. Use an AWS API access key and the region of the verified domain, e.g. `eu-north-1` |
| `CREEM_MODE` | `test` (test-api.creem.io) or `live` (api.creem.io) |
| `CREEM_API_KEY`, `CREEM_WEBHOOK_SECRET` | From Creem's dashboard, Developers. Use a `creem_test_` key for test mode and a live `creem_` key for live mode. The webhook secret must start with `whsec_` followed by at least 16 characters without spaces. |
| `CREEM_PRODUCTS` | Creem's product id for each thing sold: `starter_monthly=prod_…,…,licence_yearly=prod_…` (all eight) |
| `CHECKOUT_SUCCESS_URL` | Where Creem sends the buyer after paying. Default: the service's own page, `PUBLIC_BASE_URL` + `/v1/sandbox/paid` |
| `TURNSTILE_SECRET` | Checks the website's waitlist form with Cloudflare Turnstile. Empty: no check |
| `WEBSITE_ORIGINS` | The website's origins, whose pages may post to `POST /waitlist` (CORS). Default `https://kuvo.run,https://www.kuvo.run` |
| `WEBSITE_URL` | The website, for links in mail and the page an unsubscribe link lands on (`/unsubscribed/`). Default `https://www.kuvo.run` |
| `SPIKE_NEW_ACCOUNTS_PER_HOUR`, `SPIKE_CHECKOUTS_PER_HOUR` | Alert lines (20, 10) |
| `SPIKE_ACCOUNTS_PER_IP_PER_DAY` | Flags an IP and its accounts (3) |
| `DISPUTES_PAUSE_PER_DAY` | Pauses sales (3) |
| `RELEASE_MAIL_PER_MINUTE` | Pace of the [release email](#the-release-email), default 60, maximum 300. Check the provider's rate per second before raising it |
| `RELEASE_MAIL_PER_DAY`, `RELEASE_MAIL_PER_MONTH` | Default 50 per day and 1,500 in 31 days. The day starts at midnight UTC for Resend. For SES it covers the last 24 hours |
| `TRUST_PROXY` | `1` behind nginx: the client's address is in `X-Real-IP` |
| `PORT`, `HOST`, `DATA_DIR` | `8791`, `0.0.0.0`, `./data` |
| `BACKUP_AGE_RECIPIENT`, `BACKUP_DIR`, `BACKUP_KEEP` | For the backup command: the age public key, where backups go (`./backups`), how many to keep (14) |

**In Creem:** make the eight products (each plan monthly and yearly, and the licence monthly and
yearly) and set the webhook URL to `https://api.kuvo.run/v1/webhooks/creem`.

At startup the service makes one authenticated [product list request](https://docs.creem.io/skills/creem-api/REFERENCE)
with a three-second timeout. A 401 or 403 closes paid rentals and the licence, as do a key for the wrong
mode, a placeholder key, and a missing or placeholder webhook secret. A placeholder product ID closes
only what it's for. Other request failures are logged and leave the switches unchanged. After correcting
the settings, restart the service and turn each back on in the owner panel.

## Switching Creem from test to live

**Wait for the owner's go-ahead. Open work licences first. Leave rentals off.**
Use the account service's Compose directory on the server. Keep settings, identifiers,
links and database output in the private operator session. Run one service on the
same data volume throughout.

### Prepare in test mode

1. In **Sales** (`/admin/rentals`), stop selling the licence and turn off paid rentals.
   Confirm unsigned `GET /v1/availability` says `sales: paused`, every plan is paused
   and unavailable, and `licence.onSale` is false. Existing links can still be paid.
   Finish outstanding test changes, refunds and disputed charges in the test store.
   Record the current settings privately. Check that there have been **no live sales**
   on this database. Migration 0039 assigns pre-switch Creem records to test.
2. Run `docker compose exec -T account npm run backup` and verify the encrypted
   [backup](#backups) can be restored separately. Keep the data volume and all
   sign-in, owner, broker, provider and mail settings unchanged. A database backup
   doesn't contain the files on the rented computers.
3. With the original **test** key, products and webhook secret, install the new build
   (`docker compose up -d --build account`). Check `/health`, the startup line for
   `Creem test`, and both switches. Check migration 0039 ran, the store is recorded
   and each running owner machine matches its setup, size and paid-through date.
   If any date is missing, stay in test and reconcile that subscription first.
   Use this read-only inventory before and after the switch.

```sh
docker compose exec -T account node --input-type=module - <<'JS'
import { DatabaseSync } from 'node:sqlite'
const db = new DatabaseSync('/data/account.sqlite', {readOnly: true})
console.log(db.prepare('PRAGMA user_version').get(), db.prepare('SELECT mode FROM creem_stores').all())
console.table(db.prepare(`SELECT b.id AS subscription, s.id AS sandbox, s.plan, s.pending_plan,
  b.status, datetime(b.period_end/1000,'unixepoch') AS through_utc, s.ends_at, b.grant_id,
  r.machine_id, r.setup_id, r.phase, r.refund, r.erase_requested
  FROM accounts a JOIN subscriptions b ON a.id=b.account_id JOIN checkouts c ON c.request_id=b.request_id
  JOIN sandboxes s ON s.subscription_id=b.id LEFT JOIN rentals r ON r.sandbox_id=s.id
  WHERE a.email=lower(trim(?)) AND c.creem_mode='test' AND s.state='live'`).all(process.env.OWNER_EMAIL))
JS
```

### Change the store and keep the same machines

1. In the protected environment file replace `CREEM_MODE` with `live`, `CREEM_API_KEY`
   with the live key, `CREEM_PRODUCTS` with all eight live mappings and
   `CREEM_WEBHOOK_SECRET` with the live endpoint secret together. Set
   `OWNER_TEST_RENTALS=0`. Check the live event destination is the public account
   origin plus `/v1/webhooks/creem`. Keep the test secret separate.
2. Run `docker compose up -d --no-build --force-recreate account`. Check health,
   `docker compose logs --since 5m account` for `Creem live` and no setup errors,
   both switches off and public availability still closed. Overlap with the other
   store's saved product IDs or webhook secret stops startup. Correct the entire set.
3. The account and sign-in survive. Test subscriptions disappear from Plans in
   live mode. Pending changes, cancellations and refunds wait for their own store.
   An existing machine keeps its confirmed time. At the boundary compute stops
   and the disk is kept. No missing renewal starts deletion. For uninterrupted
   use, put each plan the owner wants to keep on a grant **before its boundary**.
   Use the full subscription ID from the inventory, once per subscription.
   Define the helper below in the private shell. Set `SUBSCRIPTION_ID` before
   its last line. Save the function separately for licence recovery.

```sh
account_post() {
  docker compose exec -T account node --input-type=module - "$1" <<'JS'
const path = process.argv[2]
const reply = await fetch('http://127.0.0.1:8791/v1/admin/' + path, {
  method: 'POST', redirect: 'error',
  headers: {authorization: 'Bearer ' + process.env.ADMIN_KEY, 'x-real-ip': '127.0.0.1'}
})
console.log(reply.status, await reply.text())
if (!reply.ok) process.exitCode = 1
JS
}
account_post "grants/from-test/$SUBSCRIPTION_ID"
```

Expect 201 and the same sandbox IDs. Recheck the inventory and Plans. Check the
grant ID, same machine and setup, no pending change or end, and the files after
waking. This keeps the whole subscription at its current size, including any
individually cancelled places still running. It replaces its test cancellation
and scheduled move with local 30-day renewal. The grant counts toward capacity
and the provider still bills Kuvo. It survives rollback. A normal new grant
would leave the old rental untouched. On 404 check the inventory before retrying.
An existing grant, another account, a missing or ended place, pending change
request, dispute, refund or deletion can prevent conversion. Don't revoke, erase
or buy another machine to fix it. Once verified, stop remaining test renewals
in the test dashboard. Their events cannot change the grant.

### Check without buying

1. Run `docker compose exec -T account node src/check-products.ts`. Require
   `Creem live key accepted` and eight OK lines. This reads the live catalogue.
   The startup log alone cannot prove key acceptance on a timeout. Compare each
   configured ID with its product in the live dashboard. Confirm recurring USD
   before tax, no trial, and these monthly and yearly amounts.

   | Product | Monthly | Yearly |
   |---|---:|---:|
   | Small (`starter`) | $19 | $190 |
   | Medium (`pro`) | $49 | $490 |
   | Large (`max`) | $99 | $990 |
   | Work licence (`licence`) | $12 | $120 |

2. With both switches off, check the deployed client's permission to create and
   read a checkout. Run this only in a private terminal without session logging.
   These two payable links have **no buyer account**. Never send them to anyone.

```sh
docker compose exec -T account node --input-type=module - <<'JS'
import { parseConfig, productId } from './src/config.ts'
import { CreemClient, CREEM_BASE_URLS } from './src/creem.ts'
import { checkProducts } from './src/check-products.ts'
import { randomId } from './src/crypto.ts'
const config = parseConfig(process.env)
const { mode, apiKey, successUrl } = config.creem
if (mode !== 'live') throw Error('Expected live settings')
const client = new CreemClient(CREEM_BASE_URLS[mode], apiKey)
await checkProducts(client, config.creem)
for (const billing of ['monthly', 'yearly']) {
  const product = productId(config, {kind: 'licence', billing})
  const requestId = randomId('probe')
  const order = await client.createCheckout({
    productId: product, requestId, successUrl, email: 'probe@example.test',
    metadata: {kuvoRequestId: requestId, kuvoAccountId: randomId('probe')}
  })
  const pending = await client.checkout(order.id)
  if (pending.id !== order.id || pending.requestId !== requestId ||
      pending.productId !== product || pending.status !== 'pending' ||
      pending.subscriptionId) throw Error('Unexpected checkout')
  console.log(billing, order.id, order.url)
}
JS
```

Open each checkout in a private browser without saved payment details. Confirm
the work licence, USD subtotal, tax and renewal interval. Close each **unpaid**.
Verify both IDs stay unpaid in Creem with no new subscription. Track them until
expiry, including before rollback. Stop if any check fails. A payment on a
probe could never deliver a licence. Cancel and refund it in Creem immediately.

3. Confirm the live webhook secret against the endpoint independently. Send a
   harmless event through the public route. Require 401 `bad_signature` first,
   then 200 `ignored` for the same bytes signed correctly. The probe has no
   subscription and cannot start a machine or grant a licence.

```sh
docker compose exec -T account node --input-type=module - <<'JS'
import { randomId, hmacHex } from './src/crypto.ts'
const url = new URL('/v1/webhooks/creem', process.env.PUBLIC_BASE_URL)
const body = JSON.stringify({id: randomId('probe'), eventType: 'kuvo.probe', object: {}})
const good = hmacHex(process.env.CREEM_WEBHOOK_SECRET, body)
for (const [signature, expected] of [['0'.repeat(64), 401], [good, 200]]) {
  const response = await fetch(url, {method: 'POST', body, redirect: 'error',
    headers: {'content-type': 'application/json', 'creem-signature': signature}})
  const result = await response.json()
  console.log(response.status, result.error ?? result.outcome)
  if (response.status !== expected || (expected === 401 ? result.error !== 'bad_signature' :
      result.outcome !== 'ignored')) throw Error('Webhook check failed')
}
JS
```

Check the live endpoint's subscribed checkout, subscription, refund and dispute
events. If the dashboard provides a sample delivery, also verify a signed event
with no subscription reaches this endpoint and gets a 2xx. The probe proves the
route and signature check. Only a delivery from Creem proves its configuration.

### Open licences and watch the first purchase

With approval and all checks green, choose **Sell the licence** in Sales. Leave
paid rentals off. Require public `licence.onSale: true` and `sales: paused` with
all sizes unavailable. Legacy `licence.available` stays false. Low machine funds,
provider pauses and full capacity only affect rentals. An admin pause of all
sales or a dispute pause still stops both. Check the reason before lifting either.
Rental sales need separate approval after recovery, wallet and top-up, real capacity
and size limits, key permissions, alerts, pause and refund checks.

Watch the first live checkout through completion. Match Creem's request ID and
checkout ID to the account rows with this private read. Rerun for each unresolved
live checkout during rollback. The event IDs in `webhook_events` match delivery
IDs in the dashboard.

```sh
docker compose exec -T account node --input-type=module - <<'JS'
import { DatabaseSync } from 'node:sqlite'
const db = new DatabaseSync('/data/account.sqlite', {readOnly: true})
console.table(db.prepare(`SELECT c.request_id, c.creem_checkout_id, c.billing, b.id AS subscription,
  b.product_id, b.status, b.paid, b.period_end, a.blocked_at,
  a.creem_live_customer_id IS NOT NULL AS has_customer
  FROM checkouts c JOIN accounts a ON a.id=c.account_id
  LEFT JOIN subscriptions b ON b.request_id=c.request_id AND b.account_id=c.account_id
  WHERE c.creem_mode='live' AND c.kind='licence' ORDER BY c.created_at DESC LIMIT 30`).all())
console.table(db.prepare(`SELECT id,event_type,received_at FROM webhook_events
  WHERE creem_mode='live' ORDER BY received_at DESC LIMIT 30`).all())
JS
```

- Expect a 200 delivery, one matching active subscription, correct product,
  `paid=1`, the paid-through date, a live customer and no block. Watch for
  `Work licence activated (Creem live)`. Access should be active as soon as the
  verified payment commits. The buyer's `GET /v1/licence` should report
  `active: true` via `subscription`. Have them reopen Plans to refresh.
- **Intervene within one minute of confirmed payment** if the licence is missing.
  This is an operator deadline. The minute job cannot discover a new subscription
  with no first event. Stop selling the licence. Keep live billing running.
  Look for 401, 503, `reading back Creem's state`, `isn't one of ours` or
  `Licence checkout recheck failed`. Verify the charge, account, checkout and
  product in the live store. Correct any settings, recreate and redeliver the
  event. A repeated receipt alone does not retry a previously ignored payment.
- With the local request ID from that checkout, use
  `account_post "licences/$REQUEST_ID/recheck"`. It reads the checkout and
  subscription again, even after sales close. Require 200 `paid` **and** active
  entitlement above. Pending, expired, a mismatch or a missing row needs review.
  Never ask the buyer to pay again or edit the database. Contact them promptly.
  If access cannot be restored, cancel renewal and fully refund the verified
  unserved charge in the live dashboard. Confirm both outcomes before reopening.

### Return to test mode

1. Close both sales and confirm public availability. Leave live credentials
   installed while checking all issued links, payments and deliveries. Closing
   sales cannot withdraw a checkout. Match the dashboard against the rows above,
   including older pages. Add `OFFSET 30`, then `OFFSET 60` and so on after
   `LIMIT 30` for earlier rows. Check the probe links in Creem separately.
   Recheck missing purchases. Take a fresh encrypted backup.
2. **If a live purchase has arrived, keep live mode with sales off** until it is
   served and its obligations have ended. Returning to test hides live access and
   cannot service a renewal or refund. Wait for open checkouts to expire or settle
   in Creem. A local hold timeout proves neither. For a live customer needing
   continuous service, run tests separately on a disposable database.
3. With no live obligations, restore the saved test mode, key, eight products and
   webhook secret together, with `OWNER_TEST_RENTALS=0`. Keep this build and
   database. Run `docker compose up -d --no-build --force-recreate account`.
   Check `Creem test`, health, grants, both closed switches and public availability.
   Never restore the pre-switch backup over newer payments or lower `user_version`.
4. Keep watching live deliveries during the change. If a charge raced the restart,
   a live signature will fail in test. Immediately reinstate the four live settings
   on the same database, recreate with both sales closed and redeliver or recheck
   as above. Confirm one active licence and contact the buyer. Never depend on
   automatic redelivery. Return to test only after step 2 holds again.

## Switching mail providers

Once Amazon grants production access and verifies [the domain](https://docs.aws.amazon.com/ses/latest/dg/creating-identities.html)
`kuvo.run` in `eu-north-1`, set `SES_REGION=eu-north-1`, `SES_ACCESS_KEY_ID` and `SES_SECRET_ACCESS_KEY`
in `account/.env`. Use an IAM access key for the [SES v2 API](https://docs.aws.amazon.com/ses/latest/APIReference-V2/API_SendEmail.html).
Set `MAILER=ses`. To keep Resend as the backup for sign-in codes, set
`SIGNIN_BACKUP_MAILER=resend` and `RESEND_API_KEY`. A key alone leaves the backup off.
To switch back, set `MAILER=resend` and clear `SIGNIN_BACKUP_MAILER` or change it to `ses`.
Keep the same database and `MAIL_FROM`.

Amazon's setup wizard assigns a default configuration set to the identity. The policy below
allows only the identity, so that default can make every send fail with HTTP 403. In SES,
open **Identities**, select the domain and remove the default under **Configuration set**,
or allow `ses:SendEmail` for that configuration set's ARN too.

**Before recreating the service**, run these from `account/` with the new settings in `.env`.
Set `TEST_ADDRESS` in your shell to an inbox you control. For SES you can also use
`success@simulator.amazonses.com`. Skip the last command if the backup is off.

```sh
docker compose build account
docker compose run --rm --no-deps account node src/check-mail.ts main "$TEST_ADDRESS"
docker compose run --rm --no-deps account node src/check-mail.ts backup "$TEST_ADDRESS"
```

Each check sends one test message through just that sender, without opening the database.
Require `accepted` from each. If a check fails, correct the settings and check again while
the old container keeps running. Only then run
`docker compose up -d --no-deps --force-recreate --wait account`. Check the startup line for
the main and backup senders and try an owner sign-in before sending to a list. An existing
release run keeps its progress, pauses and retry delays. Recheck the pace for the new provider.

With a backup, both the app and the owner page give each sender five seconds. If the first
sender cannot send or gives no clear answer, the second tries the same code once. Two copies
can arrive. A refused address or message goes no further. Look for `sign-in mail sent by backup`
when the second sender accepts it and `sign-in mail failed` when delivery could not be confirmed.
The log includes the provider, HTTP status if available and known error type. Release mail,
notices, feedback and alerts use only `MAILER`.

Use this [IAM policy](https://docs.aws.amazon.com/ses/latest/dg/control-user-access.html) with the
12-digit AWS account ID in place of `ACCOUNT_ID`. Sending needs no quota or account read access.

```json
{
  "Version": "2012-10-17",
  "Statement": [{
    "Effect": "Allow",
    "Action": "ses:SendEmail",
    "Resource": "arn:aws:ses:eu-north-1:ACCOUNT_ID:identity/kuvo.run",
    "Condition": {
      "StringEquals": { "ses:FromAddress": "no-reply@mail.kuvo.run", "ses:FromDisplayName": "Kuvo" }
    }
  }]
}
```

## Routes

All under `/v1`. Bodies are JSON sent as `Content-Type: application/json` (anything else is
refused, so no other site's form can post them). Errors are `{ "error": "<code>" }` with the codes
in `src/errors.ts`, plus `Retry-After` where waiting helps. Any signed-in call may carry
`Kuvo-Main-Computer: <setupId> <computerKey>`: the computer holding that setup's main now, sent by
the owner's computers on their account calls. It tells a rental whose plan has ended that it's no
longer main, so its erase isn't held or its hold ends ("The broker's routes" below).

| Route | Who | What |
|---|---|---|
| `GET /availability` | anyone | Plans, prices, which fit now, the licence's price, whether sandbox sales are paused (`sales`), each plan's `pitch` and `recommended` flag, and whether the licence can be bought now, whatever `sales` says (`licence.onSale`; `licence.available` is for apps up to 0.8.0-beta.104, whose button works only while sandboxes are on sale). Signed in, an account's granted plans show as on sale even while sales are paused, each with `most` (how many one rent takes on its grant). A plan off sale only because sales are paused says `paused` (not sold out) |
| `POST /feedback` | anyone | `{message, replyEmail?, environment?: {version, os}}` with `Idempotency-Key` and `Kuvo-Feedback-Install` (a random 32-digit lowercase hex token specific to feedback). 202 once accepted, including mail queued for retry. |
| `POST /signin/start` | anyone | `{email}` + `Idempotency-Key` header: mails a code; the same answer for every email |
| `POST /signin/verify` | anyone | `{challengeId, code, label?, setupId?, holder?}` returns a session token, making the account if new. A setup supplies both setupId and holder. An active setup cannot be replaced here. |
| `POST /signin/holder` | anyone | `{setupId}` returns only the holder hint or null. The hint is base64url SHA-256 of the setup ID followed by the raw computer key. |
| `POST /signin/recover` | email code | `{challengeId, code, label?, setupId, holder, token}` replaces the active setup session for the verified account atomically. The computer first saves the new random 256-bit token. No account is created. |
| `POST /waitlist` | anyone | `{plan, email, turnstileToken}` from the website (the sandbox waitlist), or `{list, email, turnstileToken}` with `list` one of `launch`, `windows`, `linux` (a release list): joined at once, nothing mailed, the same answer whether or not the address was on the list. A website join to a release list also answers with an `answerToken` (for any address, new or not). Signed in: `{plan}` or `{list}`. The website's pages call it and the next route (CORS for `WEBSITE_ORIGINS`) |
| `POST /waitlist/answers` | a join's `answerToken` | `{answerToken, system?, sandboxes?}`: the two optional questions the website asks after a launch-list join, `system` one of `mac`, `windows`, `linux` (or `null` to take it back) and `sandboxes` true or false. Only the token of a join that added the address saves, for a day; any other gets the same `{saved: true}` |
| `GET /unsubscribe?token=` | the link in the release email | Takes that address off the release lists and redirects to `WEBSITE_URL/unsubscribed/` |
| `POST /unsubscribe?token=` | the mail app | The same, as RFC 8058's one-click unsubscribe (`List-Unsubscribe-Post`) |
| `GET /sandbox/paid` | anyone | The page Creem sends the buyer's browser to after paying (`CHECKOUT_SUCCESS_URL`'s default): says that what they bought, a sandbox or a work licence, shows up in Kuvo by itself. Plain HTML, no scripts, `noindex`; it reads nothing from the request |
| `POST /webhooks/creem` | Creem | Its events, `creem-signature` checked |
| `GET /me` | signed in | The account. An optional `Kuvo-Account-Holder: <setupId> <holder>` registers an older session or refreshes its hint after handover. On this route and `GET /subscriptions`, ask with `Kuvo-Plan-Revision: 1` to get an opaque revision in that response header. It covers the account's subscriptions and rental state, including key claims, joins and accepted deletions, excluding room to switch plans (`changes`). |
| `GET /sessions`, `DELETE /sessions/:id` | signed in | The account's sessions; ending one (the current one signs out) |
| `POST /holds` | signed in | `{plan, billing, setupId?, resubscribe?, count?}`: opens the plan's Creem checkout (`checkoutUrl`) and reserves its units for 5 minutes, until `expiresAt` (`reservation`, as below; after two that ran out unpaid it reserves none and `expiresAt` is now). A new one gives up the reservation the account had open. Over 10 in 15 minutes: `too_many_holds`. `count` (1–10, default 1) buys that many of the plan in one checkout: the hold takes count × the plan's units (refused with `sandbox_limit` past ten live, `sold_out` past capacity), Creem bills one subscription with `units: count`, and paying it makes that many sandboxes; a grant with that many left covers them whole. With a grant for the plan: the sandbox is made at once, `state: "paid"`, and `checkoutUrl` is `CHECKOUT_SUCCESS_URL`. `resubscribe` names the account's ended sandbox: once paid (or on its own grant, if that still stands) that same sandbox comes back, with its machine, data and computer, instead of a new one. Refused with `not_resumable` once its machine is gone (past the export window, erased or charged back), while it's live, or while its old subscription isn't cancelled (an unpaid or paused one can still be collected and bring it back itself), and with `plan_change_unsupported` for another plan where the provider can't resize |
| `GET /holds/:id` | signed in | `{id, state, reservation?}`: how the account's own checkout stands (a hold's id, or a licence's `requestId`): `pending`, `paid`, `cancelled` or `expired` (unpaid for an hour). One that was charged always reads `paid`. A pending sandbox checkout's `reservation` is `{state, secondsLeft?, room}`: `held` with the seconds left by this server's clock, `ended`, or `none` (it never had one), and whether what it's for still fits. Without a reservation it stays `pending` and can be paid. `askHeard: true` on a paid one: it's the account's first purchase, less than a day old and not answered for, so the app may ask how they heard about Kuvo |
| `POST /holds/:id/heard` | signed in | `{answer, words?}`: how they heard about Kuvo, after a first purchase. `answer` is one of `assistant`, `search`, `x`, `youtube`, `github`, `friend`, `other`; `words` (up to 60 characters) only with `other`. Counted once as a total; asked again, or for any other checkout, it counts nothing and answers 204 all the same |
| `DELETE /holds/:id` | signed in | Cancels: its reservation ends at once |
| `DELETE /waitlist` | signed in | Leaves it |
| `GET /subscriptions` | signed in | The account's subscriptions and their sandboxes: `sandboxes` lists every one a subscription bills (several when one checkout bought several); `sandbox` is the first that goes on. A sandbox's `state` is `starting`, `ready`, `failed` (it couldn't be made; boxes since the route's start know it) or `ended`, and one starting for longer than it should has `slow: true`. `endsAt` is when one cancelled by itself stops while the others go on, else `null`. `changes` says of each other size whether the plan can be changed to it now: `room`, `sold_out` or `sales_paused` |
| `POST /subscriptions/:id/cancel` | signed in | Cancels at the end of the paid period (a granted plan's too). While several sandboxes on it still run, also ones cancelled by themselves: `several_sandboxes` (409), as an app that asks this names only one of them, and may mean one cancelled already |
| `POST /subscriptions/:id/sandboxes/:sandbox/cancel` | signed in | Cancels only that sandbox at the end of the paid period: the others renew without it. The last one that goes on cancels the subscription. Asked again, it answers as it is |
| `POST /subscriptions/:id/change` | signed in | `{plan, billing, sandboxes?}` (a licence: `{billing}`): an upgrade now, anything else at the next renewal. It's for every sandbox the subscription bills that goes on: where that's several, `sandboxes` has to name all their ids, else `several_sandboxes` (409), as the app may have shown only one. A bigger plan without room: `sold_out`; while sales are paused: `sales_paused` |
| `POST /billing/portal` | signed in | `{url}`: Creem's portal (card, invoices, cancel, renew) |
| `GET /licence` | signed in | Whether the account has the work licence, and through what |
| `POST /licence/checkout` | signed in | `{billing}`: opens the licence checkout. An admin pause of all sales or a dispute pause returns `sales_paused` |
| `GET /admin/overview` | admin | Accounts, open rentals, included work licences, anonymous feedback counts, capacity, used, held and free units, sales by plan, licences, `salesByDay` (paid purchases of the last 90 days: `day` in UTC, `product`, `sales`; a checkout with several sandboxes is one, bringing one back is none), `heardFrom` (how buyers heard about Kuvo: `answer`, `words?`, `product`, `count`), chargebacks, waitlist, release lists, the launch list's answers (systems, sandboxes), pauses, flags, alerts, `failedRentals` (rentals that couldn't be made, and failed ones still owed a refund: `sandboxId`, `accountId`, `provider`, `failure`, `detail`, `failedAt`, `refund`: `due`, `done`, `nothing`, `manual` or null for a grant), and `mainHolds`: rentals past their export window kept because they're still their owner's main computer (`sandboxId`, `accountId`, `provider`, `heldSince`, `erasesAt`, `mailed`) |
| `PUT /admin/capacity` | admin | `{units}`: the units for sale |
| `POST /admin/pauses`, `POST /admin/pauses/:id/end` | admin | Stops new sales with `{reason}`; ends a pause, a provider's too (automatic ones as well) |
| `POST /admin/providers/:id/pauses` | admin | Stops new rentals at one provider (`boat`) with `{reason}`: they go to another, and sales pause only when none is left. The overview lists these under `providerPauses` |
| `POST /admin/flags/:id/end` | admin | Lifts a flag before its day is up |
| `POST /admin/grants` | admin | `{email, plan, count?, note?}`: that email's account may take `count` (1–10, default 1) sandboxes of `plan` with no payment ([grants](#grants-sandboxes-for-the-owner)) |
| `POST /admin/grants/from-test/:id` | admin | In live mode, move the owner's running test subscription to a grant in place |
| `POST /admin/licences/:id/recheck` | admin | Recheck this store's licence checkout by Kuvo request ID. Returns the checkout state |
| `GET /admin/grants` | admin | Every grant, how much of it is used and its sandboxes |
| `POST /admin/grants/:id/revoke` | admin | Ends the grant and its sandboxes like an ended plan: the export window, then deletion |
| `POST /rentals/:id/claim`, `POST /rentals/:id/heartbeat` | a rented computer, only through `RENTAL_BROKER_URL` | Its one-time claim, then its signed heartbeat |

`GET /health` answers `ok` for the container's health check.

Installed boxes read these answers and drop fields they don't know, so add fields freely. Add a new value knowingly: a box that doesn't know a plan's `id` or `currency` leaves that plan out of Plans, shows an unknown sandbox `state` as `starting` ("Getting ready") and an unknown `pendingPlan` or `pendingBilling` as none, and refuses the whole answer for any other new value (a subscription's `kind`, `billing` or sandbox `plan`, a hold's `state`, `sales`). A new sandbox state should be a passing one: older boxes show "Getting ready" for as long as it lasts.

## The rules, and where they live

- **Sign-in** (`src/signin.ts`): codes from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ`, typed with any case,
  spaces or hyphens. Each challenge has ten minutes, one use and five wrong tries of its own.
  A later request leaves the earlier challenge valid. Stored as an HMAC with `SIGNIN_SECRET`.
- **Sessions** (`src/sessions.ts`). Web sessions expire after 12 hours. A desktop app stays signed in until the person
  signs that computer out, from it or from any other (they're listed with their last use and can
  be ended one by one). Only a token's SHA-256 is stored.
- **Feedback** (`src/feedback.ts`) accepts 10–5,000 characters after trimming, one optional reply address and optional version and OS. Every 15 minutes allow 5 submissions per installation and 20 per IP. The mailer uses a fixed sender and recipient. SQLite holds content only until mail acceptance or the final failure. A minute job retries failures after 1, 5, 30 and 120 minutes with the same provider key. It logs one generic line on exhaustion. Backups exclude pending mail. Only an opaque duplicate receipt survives for up to a day, with no content or contact information.
- **Limits** (`src/rate-limits.ts`, `src/signin.ts`): one IPv4 address or IPv6 /64 gets 20 sign-in
  starts, 30 checks, 10 waitlist joins and 30 answers every 15 minutes. Each account gets 5
  licence checkouts every 15 minutes. nginx groups the same addresses for each route.
  A single inbox normally gets 5 starts in 15 minutes and 10 in 24 hours, both rolling.
  After either limit a network with no send to that inbox in the last 24 hours still gets one.
  This allowance and the 60-second resend wait use IPv4 or IPv6 /48. The app and owner panel
  have separate allowances and timers, with a hard maximum of 30 codes per inbox across both
  in a rolling 24 hours. At 1,000 sends in a UTC day the service logs one warning and keeps sending.
- **Holds** (`src/sales.ts`): one SQL statement takes a hold only if used + new units ≤ capacity,
  no pause is open and the account isn't blocked. Per account: one reservation at a time (the newest
  checkout's), ten checkouts in 15 minutes, ten live sandboxes. The decision and the insert are one statement in a
  transaction, and SQLite runs one at a time, so two buyers can't both take the last units (the
  parallel-holds test checks it).
- **Reservations** (`RESERVATION` in `src/sales.ts`): an unpaid checkout keeps its units for 5 minutes.
  Once two of an account's or a network's ran out unpaid within a day (counted as reserved time, so
  cancelling just before the end counts too, and a spot still open counts whole), neither gets another that day: checkouts open with
  nothing reserved. A network can be an office or a mobile carrier, so this never stops anyone from
  buying: a checkout can be paid with its reservation over or without one, and paid it always gets its
  sandboxes, over capacity if need be, and also with the rentals switch turned off since its link was
  given out (`holds.offered_in`; the owner is mailed).
- **Payments** (`src/billing.ts`, `src/creem.ts`): the hold's id is the checkout's `request_id`
  and in its metadata. A webhook is checked and then only names what to read back from Creem; a
  repeat (same event id) is ignored. Read-backs of one subscription run one at a time, so events
  and answers arriving out of order still end at Creem's latest state. A sandbox exists only once
  Creem says `active` (a trial has paid nothing). A new purchase gets its sandbox even after its hold
  ran out (counted and shown as over capacity). Renewals move the paid period on; a failed
  payment keeps the sandbox through retries and mails a portal link; when Creem gives up (`unpaid`,
  `canceled`) the sandbox stops and is mailed about, and paying within the window brings it back.
  Cancelling runs to the end of the period. Upgrades run at once and Creem charges the prorated
  difference; downgrades and monthly↔yearly switch Creem's product with no proration and take
  effect on the sandbox at the next renewal, so there's never a refund. A bigger plan takes only the
  units it adds (times the sandboxes it bills), by a hold's own check and before Creem is asked: with no
  room it's refused with `sold_out`, while sales are paused with `sales_paused`, and nothing is
  charged. One that waits for the renewal takes them at once and keeps them till then. A smaller plan or
  another billing period always goes through. A change is written down (`subscription_changes`) before Creem
  is asked: after a lost answer or a restart the subscription is read back, and what Creem has decides
  whether it's done, whether the plan waiting before it is put back, and whether its units are let go.
  Cancelling one sandbox of several lowers Creem's `units` with nothing charged or refunded.
  The [seat update](https://docs.creem.io/features/seat-based-billing) sends the item's current
  `price_id` from a fresh subscription read, or its current `product_id` if the price is absent.
  The sandbox runs until the end paid for when cancellation was requested (`sandboxes.ends_at`),
  even when confirmation comes after a renewal. If Creem bills fewer than still run, the owner is alerted.
  A definitive refusal leaves the sandbox renewing and clears the pending quantity change.
  A missing product or price returns `not_found` (404) on cancellation. Other permanent refusals
  of subscription changes return `subscription_change_refused` (409). A subscription
  cancelled before its first payment is read still gets its sandboxes, for the time paid. The minute job checks renewing sandbox plans
  at the end of the paid period and retries hourly. While a renewal is unconfirmed
  or payment is being retried, compute stops at the paid boundary and the disk stays.
  A confirmed end, stop and usable export manifest start the three days for export. A missing renewal
  event alone starts neither an export deadline nor deletion. Payments arriving while the
  owner has switched off rentals remain recorded against unsold holds. The admin gets an alert
  to cancel and refund if sales will stay closed. Before fulfilling a deferred order,
  the service checks both the subscription and its payments, even if no further webhook
  arrives. A cancellation preserves the remaining paid time. A full refund or chargeback
  leaves no paid time from that charge. If the charge is still missing, the order waits.
  Resubscribe only restores the requested disk. If it can no longer be restored, or an old
  subscription renews with no live sandboxes left, Kuvo requests immediate cancellation
  and checks again after an hour if needed. The owner reviews the charge and refunds any
  unused payment manually. If other sandboxes remain, the owner reviews the quantity too.
- **One licence each** (`src/billing.ts`, `src/refunds.ts`): a licence checkout still open is given out
  again instead of a second one. If two are paid all the same, Creem is asked whether both go on and when each
  was paid (word of them comes in any order): the one paid last is cancelled within minutes and refunded in full
  (`doubled_licences`), or the one its buyer has set to cancel by then, and its buyer is told by mail once it has ended; it follows the rules for refunds below.
  If only one goes on, it's kept.
- **Chargebacks**: a dispute blocks the account from buying again, stops that sandbox at once
  (it never comes back) and cancels its billing, tried again every hour until Creem confirms it, with an alert each day it doesn't.
- **Refunds** follow Creem's state, like everything else: a full refund ends the subscription
  there, and so the sandbox; a partial (goodwill) one leaves both running. The service makes two
  refunds itself: a paid sandbox that can't be made (below, `src/refunds.ts`) and a second work licence.
- **Two switches** (`src/owner-settings.ts`): the owner sells rentals and the work licence apart, and
  each refuses to open while its own setup is incomplete. Both need Creem's key for the mode, the
  webhook secret and their own products; rentals also need a provider. In Creem's test mode either is
  sold only to the owner. A full quota, a provider's trouble and a run of failed rentals never stop
  the licence; a pause of all sales (disputes, the admin's) stops both.
- **Spikes and pauses** (`src/spikes.ts`, `src/pauses.ts`): only checkouts created at Creem count.
  3 accounts reserving from one network in a day without paying flag that network and those accounts for
  a day: their checkouts reserve nothing, and all of them can still buy. Over 10 checkouts, or over 20 new
  accounts checking out, in an hour only alert the admin (mail at most once an hour, and on the
  overview). 3 disputes in 24 hours pause all new sales, and so does the admin's switch. A
  provider's alarms pause only that provider, as does the admin's switch for it. Sandboxes stop
  selling only when every provider is paused, and the licence doesn't stop for them. A grant skips both kinds.
  Boat checks for refused starts, starts near its limits and funds below a week of compute for
  all live rentals. While `new_rentals` is `test`, it skips the reserve and ignores any open
  balance pause. That pause applies again immediately when testing ends. Only the admin ends it.
  A run of failures pauses every provider (kind `failures`): paid sandboxes that couldn't be made
  for 2 different accounts in the same store within 24 hours (counted once failed for good, after their own tries,
  with a refund owed or made; never a grant, one still being made or slow, or one its buyer
  cancelled; two from one account count once). The admin is mailed them once; sandboxes already
  sold keep running, and failures from before the admin ends it don't count again.
  Only the admin ends a pause, except one whose cause a check can see has passed: boat paused
  because it couldn't be asked for its limits is unpaused by itself once they read again. A
  provider's key that's refused (401) or may not make a read the service uses (boat: `BOAT_ACCOUNT_KEY`
  unset, or without `account.read` for `/limits`, a 403) pauses nothing: it's the admin's `provider_scope`
  alert (mail at most daily per provider and cause, on the overview and on Rentals in the owner's
  panel), saying which it is and what to do. The account key only serves our own checks, so while paid
  rentals are off and no computer runs at the provider, its trouble isn't mailed. At start the service also
  checks, by reads alone, that the account key reads `/limits` and `/me` and the sandbox key lists
  sandboxes and (where boat's list of keys plainly says) has `network.write`, logging one line for
  each gap; the sandbox key's own refusals on the account's reads are expected and say nothing.
- A paid sandbox still waiting to join after 24 hours sends one alert to the admin, even if
  the computer that bought it never returns. It contains the sandbox ID and the time Kuvo
  recorded the purchase. A replacement machine on that plan does not reset the clock.
- **A rental that can't be made** (`src/rentals.ts`): every failed provider call is logged with the
  provider's HTTP status and error code (`403 api_key_action_forbidden action=network.write`),
  never its body. A refusal trying again won't change (two consecutive 401s, a 403, or a 400 or 422 that isn't a
  rate, limit or funds code) while making the machine stops it: the rental's phase is `failed`
  with its reason stored, its owner's app says it couldn't be made and that Kuvo has been told, the
  admin is mailed, the overview lists it under `failedRentals`, and its provider is paused
  (`refused`) so nothing more is sold there. Machines failing three times in a row before they
  join end the same way, without a pause. A paid one is refunded by itself (`src/refunds.ts`): its
  subscription is cancelled at once at Creem (so it never renews), then each payment for a period
  it never ran in is refunded (`POST /v1/refunds`, whole payments only), chosen once and kept on the
  rental. An incomplete list, pending charge or lone decline keeps the selection open.
  The service retries and alerts the admin once after 14 days without a settled charge. An unconfirmed cancellation alerts the admin to stop renewal and blocks
  refunds until cancellation is confirmed. Kuvo reads each payment before requesting a refund
  and never asks twice while Creem has it on its way. Its owner's
  app says the payment was refunded only once Creem confirms it. A refund Creem won't make is tried
  again (10 minutes, doubling, at most 6 hours) and alerts the admin (`refund_failed`); fix it in
  Creem's dashboard and the next try sees it. Each payment is kept as asked before Creem is asked,
  so an answer lost to a timeout or a 5xx is never asked again: the admin is alerted, and the next
  reads confirm it (only a plain no, failed, canceled or a 4xx, is asked again). A refunded rental is never made again: fixed, its owner
  buys again. A grant isn't refunded, and a restart of the service tries it (and any other failed
  rental not refunded) again from a fresh claim: fix the cause (usually the key's scopes, or a
  setting), restart, then end the provider's pause. One whose subscription bills other sandboxes
  too isn't refunded by itself (Creem's API refunds only whole payments): the admin's mail says to
  refund its share in Creem's dashboard. A refusal trying again won't change on any other call (to
  stop, start, renew a lease, delete or read a machine) pauses its provider too, and every
  automatic provider pause mails the admin (`provider_paused`) what was refused, its status and its
  code. One only the admin ends is mailed each time it opens. A self-ending pause is
  mailed at most hourly per cause on opening, with a daily reminder while it lasts.
  After a restart, an uncertain create is looked up by label until it appears or the
  claim (30 minutes) and its one-hour recovery window expire. The service never resends the
  old key with changed settings. An unregistered machine whose claim expired or was superseded
  counts as a failed start. A registered guest waiting for its owner keeps its disk.
  Passing refusals (rate limits, capacity, funds, outages, timeouts) keep their backoff. One
  getting ready for longer than five minutes is listed with `slow: true`, and its owner's app says
  it's taking longer than expected (a start from the image should take two or three).
- **Waitlist** (`src/waitlist.ts`): single opt-in. Website joins pass Turnstile (when
  `TURNSTILE_SECRET` is set) and count at once. A website join only adds an address that isn't on
  the list (even one already mailed stays as it is: only the signed-in app changes a plan or joins
  again) and mails nothing, so every address gets the same answer as fast; it hears of room
  within the minute. When there's room, entries are mailed in order, counting each one's plan
  against the free units for an hour (`HEAD_START`), so a spot that short reservations take and give
  back again and again is mailed about once, and to the next in line an hour later; a signed-in join while there's room is mailed at once.
  Leaving or paying for a sandbox removes the entry and any queued offer for that address.
  The first confirmed payment for a checkout does this in the same transaction, even if delivery
  waits. A failed payment, a grant or a licence purchase leaves the entry alone. A refund never
  puts it back. Repeat notices and renewals leave a later join alone. Migration 0038 applies the
  same cleanup once to existing purchases. Release lists stay separate.
- **Mail** (`src/outbox.ts`, `outbox`): a mail nobody waits for on screen is written down with what it
  tells of, in one transaction, and sent on a timer of its own (every 5 seconds, 10 at a time), so a
  slow sender holds up neither payments nor sandboxes. A lost answer for a sign-in retries the same
  code once, through the [backup sender](#switching-mail-providers) if configured. Notices retry
  while useful (normally three days). With SES a second copy can arrive,
  including for feedback. Resend deduplicates the same key for 24 hours.
  What a mail says is looked at again just before it goes
  (`about`): nobody who renewed or paid while it waited is told that their sandbox or licence stopped.
- **Answers** (`src/release-lists.ts`, `waitlist_answers`): after a launch-list join the website
  asks which system the person uses and whether sandboxes interest them too, both optional. The
  join's answer token says whose answers they are, so they need no second human check; only a join
  that added the address keeps the token's hash (for a day), so joining with someone else's address
  can't change their answers, and every join gets a token alike. Unsubscribing deletes them.
- **Release lists** (`src/release-lists.ts`): the same checks and limits as the waitlist's website
  joins, one entry per address and list, never mailed when room opens. Each person gets one mail
  when Kuvo is out ([the release email](#the-release-email)), with an unsubscribe link and
  `List-Unsubscribe` headers. The link's token is the address (base64url, so readable) and list
  signed with `SIGNIN_SECRET` (nothing stored; changing that secret ends old links; nginx keeps no
  log of it), and opening it takes the address off every release list at once: they share one mail,
  so a mail scanner opening it after delivery takes off nothing still to come.
- **The minute job** (`everyMinute` in `src/app.ts`, on a timer in `src/server.ts`): holds that
  ran out, the waitlist, subscriptions to read back, boat's alarms, and old rows.
- **Storage** (`src/db.ts`): one SQLite file (`DATA_DIR/account.sqlite`) through Node's
  `node:sqlite`, WAL mode, `migrations/` applied in order at start.

## The release email

`src/release-mail.ts` sends "Kuvo is out", and only when the owner presses for it: **Release email**
in [the owner panel](owner-panel.md). Nothing else starts it.

- **One press means everyone who hasn't had it**, one email each. Someone on one list gets that
  list's (Kuvo, Kuvo for Windows, Kuvo for Linux, each with its own download page); someone on two or
  three gets Kuvo's, whose page has every system. The launch list's answers aren't used for it.
- **A test comes first**: all three emails, to `OWNER_EMAIL` alone. If a deploy or a setting
  changes the email, it needs a new test, also halfway: sending pauses until then. The confirm step says how many people get it, and a press reaches nobody who
  signed up after that number was counted. They stay on the list, the panel counts them, and the
  same steps send it to them alone.
- **Never twice.** Before a send, `release_mail` records the attempt on disk. Resend remembers
  the address's key for [24 hours](https://resend.com/docs/dashboard/emails/idempotency-keys).
  A crash or lost answer allows a replay with that key for 23 hours. After that, or on switching
  to SES, open attempts become unconfirmed. SES has no such key, so we record **unconfirmed**
  before contacting it. A crash at that point can mean one person gets no mail. A timeout,
  [server error](https://docs.aws.amazon.com/ses/latest/dg/troubleshoot-error-messages.html)
  or missing confirmation leaves it unconfirmed, even on a switch back. Nobody can retry it.
- **Failures.** The owner can retry definite message refusals. Three in a row pause the run.
  SES account, key, domain, throttling and unknown client errors keep the address eligible.
  The run waits 1, 5, 15, then 30 minutes between attempts. Resend access errors pause the run
  and a Resend quota error waits for midnight UTC.
- **SES limits.** Check the [regional quotas](https://docs.aws.amazon.com/ses/latest/dg/manage-sending-quotas.html)
  in SES. Set the pace below the approved rate and leave room for other mail in each rolling
  24 hours. The panel counts release sends and unconfirmed attempts across providers. SES
  doesn't return usage when accepting a message. The 31-day cap is Kuvo's own.
- **Resend limits.** Resend allows
  [10 requests a second per team, and on the free plan 100 emails a day (UTC) and 3,000 a month](https://resend.com/docs/knowledge-base/account-quotas-and-limits),
  received ones included; paid plans have no daily limit. `RELEASE_MAIL_*` keep it to half of that
  by default, so sign-in codes keep the rest. On a paid plan, raise the day and the month, never to
  the plan's full quota, and restart: it goes on where it stopped.
- **Sent means the provider accepted it.** Check bounces and complaints with the provider.
  Press **Pause** if they climb, since a provider suspension would stop sign-in codes too.
- **Restoring a backup.** It doesn't know who got the email since. One taken while it ran comes back
  paused, and the panel warns in any case: sending from there reaches those people again.

## Deploy it beside the relay

The same shape as `relay/`: a sparse checkout of the repo on the VPS with `account/` in it, its
own `.env` (never committed), a container capped at half a CPU and 256 MB, reached only through
the edge proxy on its own network.

Once:

```sh
cd /root/projects/kuvo-link            # the relay's sparse checkout
git sparse-checkout add account relay docs box/resources/usage/pricing
cd account
cp .env.example .env                   # fill in; add COMPOSE_FILE=docker-compose.yml:docker-compose.vps.yml
chmod 600 .env
mkdir -p backups && chown 1000:1000 backups
# Skip these two steps if the edge project already made and attached the network.
docker network create edge-kuvoaccount
docker network connect edge-kuvoaccount "${EDGE_PROXY:?Set EDGE_PROXY to the edge container name}"
```

Roll out the edge changes in this order.

1. Check the edge's `cloudflare-aop.conf`. Enable Cloudflare's client certificates for
   Authenticated Origin Pulls on `link.kuvo.run` and `sandbox-broker.kuvo.run`, then on
   `kuvolink.porigam.com.tr` in its separate zone. Verify that `api.kuvo.run` already has
   them enabled and leave that setting in place.
2. Back up the account database, then deploy the account service.
3. Install all five nginx files together. They are `01-kuvo-common.conf`, `kuvo-link.conf`,
   `kuvo-link-proxy.conf`, `kuvo-account.conf` and `kuvo-sandbox-broker.conf`.
   Run `nginx -t`, then reload nginx once it passes. Check both relay names and the broker.

Rolling back nginx alone is safe. Before turning off Authenticated Origin Pulls for the
three names, remove the `cloudflare-aop.conf` includes from `kuvo-link-proxy.conf` and
`kuvo-sandbox-broker.conf`. Run `nginx -t` and reload nginx after it passes. Only then
turn off the Cloudflare settings. Leave the account host's setting in place.

The server blocks in `nginx/kuvo-account.conf` use the shared http-level settings in
`../relay/nginx/01-kuvo-common.conf`, the edge listen and TLS includes, and Let’s Encrypt
certificates (the edge mounts `data/letsencrypt` at `/etc/letsencrypt`). HTTP serves ACME
challenges and redirects to HTTPS. In Cloudflare:
`api.kuvo.run` proxied (orange cloud), SSL mode Full (strict), and a custom rule that blocks `/v1/admin`
and `/v1/admin/*` there: the admin API is used only on the server. `/admin` stays reachable.

Build from the repository root. The [Dockerfile](Dockerfile) also copies the relay address
parser, the telemetry catalog and pricing snapshots. Back up SQLite before each schema
upgrade. Follow the [rollback rules](owner-panel.md#account-container). Install
`relay/nginx/01-kuvo-common.conf`, `relay/nginx/kuvo-link-proxy.conf`, `account/nginx/kuvo-account.conf`
and `account/nginx/kuvo-sandbox-broker.conf` together. The zones have new names for a graceful
reload. Run `nginx -t` in the edge container before reloading it.

To start or update:

```sh
cd /root/projects/kuvo-link && git pull --ff-only
git sparse-checkout add account relay docs box/resources/usage/pricing
cd account
docker compose build account && docker compose up -d --no-deps --force-recreate --wait account
```

### Marketplace list

Every Kuvo can read `https://api.kuvo.run/v1/marketplace/signed` without an account, and takes the
list only with a good signature by the Marketplace key (or the offline update key). nginx serves
the file `/root/projects/edge-proxy/nginx/marketplace/signed.json` on the VPS directly (the
edge mounts the directory read-only at `/opt/edge/nginx/marketplace`). It uses ETags, a
five-minute cache, noindex and no request address logging. A missing file answers 404.
Install `nginx/kuvo-account.conf` and the `$kuvoaccount_log_limited` map from
`../relay/nginx/01-kuvo-common.conf` together so rate limits and redirects also skip
the access log. Validate the edge configuration and reload as usual. Publishing the list
needs no reload or account service rebuild.

**The key.** Its owner makes it once, in Terminal on the Mac they sit at, with one command that needs
no checkout (`<commit>` is a reviewed one on main):

```sh
bash <(curl -fsSL https://raw.githubusercontent.com/serhatandic/kuvo/<commit>/scripts/make-marketplace-key.sh)
```

The private half goes from the clipboard into the owner's Vault, as the API key `KUVO_MARKETPLACE_KEY`;
the command prints the public half, which is pinned as `MARKETPLACE_KEY` in
`box/crates/kuvo_keeper/src/marketplace_key.rs`. The pin counts only once
`node scripts/marketplace-list.mjs check-key` passed through `vault_run`: that shows the Vault holds
the other half. While a test key is pinned, or the pinned key hasn't signed the list in
`~/.kuvo-code-build/marketplace/signed.json`, no release can be built, signed or published. Once the
public half is handed over, the command isn't run again and the Vault's item isn't deleted.

**Signing.** Only from reviewed main: what's signed is offered on every computer. On a computer that
has the Vault item, from a clean checkout of main as it was reviewed, run
through Kuvo's `vault_run` with `variables: { KUVO_MARKETPLACE_KEY: "KUVO_MARKETPLACE_KEY" }`:

```sh
node scripts/marketplace-list.mjs sign   # catalog/index.json, into ~/.kuvo-code-build/marketplace/signed.json
```

It refuses a key that isn't pinned, changes that aren't committed, a snapshot `catalog/build.ts`
wouldn't make, an ID listed twice, and a revision that isn't above the published one or is more than
100 above it. The published list says its revision only with a good signature by a pinned key (while
the test key is pinned: the offline key); a 404 means none is published yet, and counts as 0. After
replacing the Marketplace key, publish a list signed with the offline key first, then pin the new
one. It adds the day
it was signed to the list (`signed`): no Kuvo judges it yet, but one can later. The key is never on
the VPS: copy `signed.json` there. On another computer that makes a release, put the published file
in that same place.

**Publishing.** From the repository checkout on the VPS, install the publish command, then:

```sh
install -m 755 account/scripts/kuvo-marketplace /usr/local/sbin/kuvo-marketplace
kuvo-marketplace check signed.json     # validate without publishing
kuvo-marketplace publish signed.json   # save the current file and publish the new one
kuvo-marketplace status                # current and previous files, HTTP status and ETag
kuvo-marketplace rollback              # restore the previous file (again to swap back)
kuvo-marketplace unpublish             # return 404, keeping the removed file for rollback
```

A Kuvo never goes back to a lower revision: to take back an entry, sign and publish a list
with a higher one.

COMPAT(2027-03-11): Kuvo up to 0.8.0-beta.104 reads the list without its signature at
`https://api.kuvo.run/v1/marketplace`. The publish command writes that file (`index.json`) from
the signed one each time. It goes with the other code for those betas: `plain` in the command, its
nginx location and log line, and the file.

On the VPS the command uses Python 3, `flock`, standard Linux file utilities and `curl`.
It checks a list of up to 2 MiB, format 1, a positive 64-bit revision and the three arrays
(`apps`, `agents` and `skills`). Each can hold up to 100 entries with distinct IDs.
Any one can be empty, but the catalog must contain at least one entry. Check the
[contents and revision order](../catalog/CONTRIBUTING.md) before publishing.
`MARKETPLACE_DIR` overrides the directory above and
`MARKETPLACE_URL` overrides the address reported by `status`.

### Anonymous analytics

The published event list is [docs/telemetry.md](../docs/telemetry.md), checked against
the Rust catalog. The account image includes this file and the public price snapshots, so the
server never accepts an unlisted field. It accepts the box's literal public path
`POST https://api.kuvo.run/analytics/v1/batch` (no rewrite), with up to 100 events and
64 KiB of JSON per request.

Before enabling it, the deployer must:

- Give the account container access to the existing OpenPanel API's **private Docker network**.
  Add that external network to the VPS compose override with the actual network name; keep the
  account default network first for outbound mail and payments. Do not publish OpenPanel's
  Track endpoint on the public Internet for Kuvo's box events.
- Set `OPENPANEL_TRACK_URL` to the internal API's full HTTP(S) Track URL (OpenPanel 2.3.0's API
  serves `/track`; e.g. `http://openpanel-op-api:<internal-port>/track`). Set
  `OPENPANEL_CLIENT_ID` and `OPENPANEL_CLIENT_SECRET` from a write-only project client in the
  private `.env`, never in git. All three must be set together; with none the route returns
  503 and the rest of the service works as before.
- Install the updated `nginx/kuvo-account.conf` and `relay/nginx/01-kuvo-common.conf` in the
  edge proxy, validate its configuration, then reload it. `TRUST_PROXY=1` requires the
  existing trusted Cloudflare-only edge to overwrite `X-Real-IP` from the visitor address.
  The analytics locations and their edge 429s do not log requests or headers; do not add
  logging of this path at Cloudflare or any other proxy. Set OpenPanel API and worker
  `LOG_LEVEL=warn` (or silence logs), disable verbose client logging, and do not export
  OpenPanel logs to another service.
- Set the agreed OpenPanel retention (events with their shortened addresses and location
  estimates for 30 days, daily totals and event names, times and counts without IDs, addresses
  or other details for 13 months). Verify a test event and its properties in the dashboard
  before opening ingestion to release builds.

The account service returns 202 with accepted/dropped event counts and dropped property count,
400 for malformed batches, 413 for oversized batches, and 429 with Retry-After for quotas.
Each install gets token buckets of 600 events/hour and 5,000/day; each address gets
6,000/hour and 50,000/day, including rejected events, and may introduce at most 50 new
install IDs per rolling day. Four batches can deliver concurrently. Rate limits key the IPv4
address or IPv6 /64 by a random, process-local HMAC, never logged or stored on disk. Inactive limiter entries
expire after a day; maps have hard caps. It sends only the validated payload, with the setup ID as
OpenPanel's profile ID, `platform` from `os`, `event_schema_version` from `schema`,
a clamped timestamp, and a shortened client address (IPv4 `/24`, IPv6 `/48`, or `0.0.0.0` for
6to4, private, loopback, Tailscale `100.64.0.0/10` or unreadable addresses) in `__ip` and `x-client-ip`
so OpenPanel can work out the country and roughly the region or city.
Starting with Kuvo 0.8.1, only events with `properties.setup_origin: true` get a shortened
address. The service uses `0.0.0.0` in both places for every other computer and for an
invalid flag. It consumes the flag here, before forwarding. Events without it (through
0.8.0) keep the previous address rules. Deploy the service first. This needs no migration
or record of which computer started a setup.

Cloudflare sees the whole address when forwarding the request. The account service never stores it or
passes it on. Frame names must be known Kuvo steps, and model names must be `other`,
on the server's shipped price lists, or a slash-free name
starting with a known maker's model family (custom providers never carry a model other than
`other`). No client headers are forwarded.
A failed upstream returns 503 (the box will retry); as with any partial upstream delivery,
a retry may repeat events already accepted. The batch delivery deadline is 10 seconds.

## Backups

`npm run backup` (`src/backup.ts`) makes a consistent copy with `VACUUM INTO` (safe while the
service runs), checks it, encrypts it with age to `BACKUP_AGE_RECIPIENT` and writes
`kuvo-account-<time>.sqlite.age` to `BACKUP_DIR`, keeping the newest 14. Only the public key is on
the VPS: keep the private key (`age-keygen -o key.txt`) somewhere else, offline.

Daily, off the machine (yours to set up): a root cron on the VPS such as

```cron
15 3 * * * cd /root/projects/kuvo-link/account && docker compose exec -T account node --experimental-strip-types --disable-warning=ExperimentalWarning src/backup.ts && rclone copy backups/ offsite:kuvo-account-backups/
```

with any off-site target `rclone` or `rsync` reaches (another machine, object storage with
versioning). The files are encrypted, so the target needn't be trusted with their contents.

To restore: stop the service, decrypt the newest backup, put it in place of the database, start.

```sh
age -d -i key.txt kuvo-account-<time>.sqlite.age > account.sqlite
docker compose stop account
# Copied in as the container's own user (uid 1000), so the service can write it; the old WAL goes.
docker compose run --rm --no-deps -v "$PWD/account.sqlite:/restore/account.sqlite:ro" --entrypoint sh account \
  -c 'cp /restore/account.sqlite /data/account.sqlite && rm -f /data/account.sqlite-wal /data/account.sqlite-shm'
docker compose start account
rm account.sqlite
```

## The hardening, in four parts

1. **Cloudflare's proxy in front**: `api.kuvo.run` is proxied, so the VPS's address isn't the
   service's, and Cloudflare takes floods before they reach it.
2. **nginx accepts only Cloudflare, with rate limits**: HTTPS connections from anywhere else are
   dropped; the visitor's address comes from `CF-Connecting-IP`; sign-in, the waitlist and admin
   each have their own `limit_req` (`nginx/kuvo-account.conf`).
3. **Its own capped container**: half a CPU, 256 MB and no swap, 64 processes, a read-only
   filesystem, no capabilities, no host port, its own network to the proxy; the user's other apps
   on the VPS keep their share whatever happens here.
4. **Daily encrypted off-site backups**: `npm run backup` with age, shipped off the machine by cron.

## What it stores

Each checkout records its Creem store. IDs alone don't name the store, and a
subscription can change products. Checkout reservations, payment history and
customer portal links follow that store. Grants, machine capacity, account
blocks and existing pauses apply across modes. See [the switch procedure](#switching-creem-from-test-to-live).

Emails; account ids; hashed sessions; Creem customer and subscription ids, products and states;
plan and sandbox states; HMACs of networks (rate counters, checkouts and flags for a day, plus a
recipient-specific digest kept with each sign-in challenge for a day); waitlist emails until they buy or leave; release list emails, and the launch list's answers (a system, sandboxes or not), until they
unsubscribe or 365 days after the release email was first sent, when the minute job deletes them
(`eraseReleaseLists`); only the counts of emails sent stay. How buyers
heard about Kuvo is kept as totals alone (`heard_from`, `src/heard.ts`): a count for each answer and
product, with no account, purchase or time; the checkout keeps only that it was counted. To take someone off by hand, delete their
address from `release_lists`, `waitlist_answers` and `release_mail`. No card
data (Creem holds it), no conversations or files.


## Rented computers on boat.dev

A paid (or granted) sandbox is a Linux machine at [boat.dev](https://docs.boat.dev/api/v1) that
joins its owner's setup as one more computer. The service owns the machine's lifecycle and never
its contents: it makes the machine from a template, hands it a one-time claim, renews its
auto-stop lease while it works, stops it once it has been idle (an hour), starts it again on use, keeps
its stopped disk alive, and deletes it when the plan ends. The design is
[docs/architecture/sandboxes-boat.md](../docs/architecture/sandboxes-boat.md).

### boat's API, as this service uses it

From boat's reference (read 5 December 2026; the shapes are recorded in `test/boat-samples/`,
which the stand-in `test/fake-boat.ts` answers with):

| What | Call |
|---|---|
| Make | `POST /sandboxes` `{type, ttlSeconds, from, noEnv: true, monitoring: false, labels, name, files}` (plus `network: {mode: "open", inbound: "boat-only"}`, left out only with `BOAT_INBOUND=open`) with an `Idempotency-Key` per claim (boat keeps keys 24 hours) → 202 |
| Find a lost create | `GET /sandboxes?label=kuvo-rental=<id>&limit=200`, following `pageInfo.nextCursor` while `hasMore` |
| State | `GET /sandboxes/:id` → `sandbox.state`: `provisioning`… `ready`/`idle`/`running` (up), `archiving`, `archived` (stopped, disk kept), `error`, `cancelled` (deleted) |
| Lease (keep-alive) | `PATCH /sandboxes/:id {ttlSeconds}`: boat stops it that long from now unless renewed; the service renews two hours at a time each minute the guest heartbeats, never past the paid period |
| Stop | `POST /sandboxes/:id/stop` → 202 (saving its disk) or 200 (already stopped) |
| Start | `POST /sandboxes/:id/resume {type, ttlSeconds}` → 202; `409 sandbox_stopping` while a stop finishes |
| Delete | `DELETE /sandboxes/:id` with `X-Ascii-Confirm-Delete: <id>` → 202 pending. Keep the machine ID until a read confirms removal |
| Export | `GET /sandboxes/:id/snapshots/latest`, then `GET /snapshots/:id/download`. The buyer receives the signed final inventory link, the whole chain in order, each chunk's size, digest and link, and the opening information for sealed layers. Only the buying computer builds the archive. |
| Alarms | `GET /limits` (with `BOAT_ACCOUNT_KEY`): `canStart`, `startWindowFull`, `starts.{minute,hour,day}`, `wallet.balanceDollars`, `planIncluded.vmHoursRemaining` |

Errors are `{ok: false, code, error: {code, message, details}}`; every 429 carries `Retry-After`,
which the service waits out (5 seconds to 10 minutes). `402 billing_required`, `429 rate_limited`
or `limit_reached` and `503 no_ready_machine` also pause new sales, until the admin ends the pause
(grants go on regardless). A create boat refuses outright (a wrong template, no funds) makes
nothing, so the next try starts over with a fresh claim; so does one whose answer was lost and
that hasn't appeared an hour after its claim ran out. A machine in `error` before it joined is
deleted and made again, at most three in a row (`FAILED_MAKES` in `src/rentals.ts`).
When the holder supports cancellation, the service waits for the setup to settle
a registered key first, even when the provider says the machine is gone. After three failures the owner sees that
the rental could not be made and the admin gets an email. If the machine already
joined, the service records the failure and leaves the machine in place.

Worth knowing about boat:

- **Sizes**: Small runs on `small` (2 vCPU, 4 GB, 51 GB disk, $0.018 an hour), Medium on `default`
  (4, 8 GB, 51 GB, $0.036), Large on `large` (8, 16 GB, 111 GB, $0.072). The $20 plan includes
  $20 of machine time (555 `default` hours) a month; there's no charge for egress.
- **Starts are limited**: on the $20 plan 12 a minute, 60 an hour and 200 a day (the limits
  page's example says 10/50/150: check `GET /limits`). Every wake is a start. Past the included
  starts, each costs $0.03–$0.07, and past six times the limit they fail.
- **A stopped disk is kept at least 14 days**, then may be cleaned up (boat only reports them
  today). The service starts a stopped rental for a minute every 7 days to keep it.
- **No wallet or billing in the API**: top-ups and the plan are the dashboard's. `GET /limits`
  shows the balance.
- **A new sandbox stops itself after an hour by default**: the service always sends its lease.
- **`env` may not reach systemd services**, so the rental's settings (its id, the broker and the
  one-time claim) go only in a file boat writes at first start (`/tmp/kuvo-rental.env`), which the
  template's service keeps.
- **The network is open**, like a person's own computer: a rental reaches any site (webmail, shops,
  airlines, package sources). boat blocks outbound port 25 in every mode, on the host; each
  sandbox is its own VM. Its outbound modes are only open, deny, allow and environment, with no
  deny-list or port rules, and since December 2026 any host limit (`allow`, `deny` or
  `inbound: "boat-only"`) needs boat's $500 plan unless the account is older. Inbound only from
  boat is the default, so a plan without host limits fails a create loudly rather than opening
  inbound: check `GET /limits?include=features` before setting `BOAT_INBOUND=open`.
- **Inside, Kuvo runs as `kuvo`**, a user without general sudo, and boat's own `user` (passwordless sudo,
  boat's key, boat's tunnel) is closed to it. Root's rules (`boat-template/firewall.nft`, applied
  by `kuvo-firewall.service` on every boot and again each time Kuvo starts) refuse port 25 for
  everyone, and for `kuvo` private, metadata, link-local, CGNAT, multicast and reserved addresses,
  IPv4 and IPv6; name lookups still reach the machine's resolver. Mail apps' 465 and 587 stay open.
  The account API and boat's API are reachable like any public site; neither takes anything a
  rental holds (the broker host passes only claim and heartbeat; the rental has no boat key).

### Settings

None is required for the rest of the service. Rentals turn on only when the broker's three
settings and at least one provider's are valid; any set but not all valid leaves rentals off with
one `Rentals are off: …` line (or, with another provider still on, `Some rental providers are off: …`).

| Name | What |
|---|---|
| `RENTAL_BROKER_URL` | `https://sandbox-broker.kuvo.run`: the only name of this service a rental reaches, whatever its provider (claim and heartbeat; `nginx/kuvo-sandbox-broker.conf`). `BOAT_BROKER_URL`, its older name, is still read when this isn't set |
| `RENTAL_BROKER_SECRET` | 32+ random characters (`openssl rand -base64 48`), stable: it keys every rental's claim and broker key. Older name `BOAT_BROKER_SECRET` |
| `RENTAL_RELAY_WAKE_SECRET` | 32+ random characters, the relay's `CUSTODY_WAKE_SECRET` too. Older name `BOAT_RELAY_WAKE_SECRET` |
| `BOAT_LIVE` | `1` to use a real boat (`BOAT_API_BASE` not on loopback). A loopback stand-in runs without it |
| `BOAT_API_BASE` | `https://boat.dev/api/v1` |
| `BOAT_API_KEY` | A boat key (`boat_…`) for this service's sandbox calls only, scoped to `sandbox.create`, `sandbox.read`, `sandbox.update`, `sandbox.stop`, `sandbox.resume`, `sandbox.delete`, `snapshot.read` and `network.write` (a create asks for inbound only from boat unless `BOAT_INBOUND=open`; without it boat refuses every create, `403 api_key_action_forbidden`): no `account.*`, `exec`, `file.*`, `ssh` or `agent.prompt`. It's never used for the account's reads, and boat refusing it there is expected. Rotate it through this file |
| `BOAT_ACCOUNT_KEY` | A boat key that can read the account (`account.read`): `GET /limits` (the funds, start and capacity checks each minute), `GET /me`, and at start `GET /api-keys` (whether `BOAT_API_KEY` has `network.write`). Only ever read calls, and never a sandbox call. On the server it's the Vault item `BOAT_SUPER_KEY`. Unset: those checks are off, nothing is paused for it, and the admin gets one alert, `boat account key not set: limits unchecked` |
| `BOAT_TEMPLATE` | The saved image every rental starts from (`kuvo-rental`, made by `boat-template/build.mjs`). Without it rentals are off, and the log says so |
| `BOAT_INBOUND` | Optional. Unset or `boat-only`: creates ask boat to take inbound connections only from boat itself (`network: {mode: "open", inbound: "boat-only"}`), outbound open. `open`: no network field, boat's default (open both ways); set it only if `GET /limits?include=features` shows our plan has no host limits. The old `BOAT_NETWORK_ALLOW` is no longer read |
| `BOAT_EXPORT_HOSTS` | Comma-separated exact host names or shard patterns for boat's HTTPS snapshot downloads. If unset, the service refuses exports and logs the failed check without the address |

For boat's OVH buckets, one pattern covers the base bucket and new numbered shards.

```env
BOAT_EXPORT_HOSTS=ascii-snapshots-par*.s3.eu-west-par.io.cloud.ovh.net
```

Place `*` immediately after the bucket name, before the first dot. It matches either nothing
or a hyphen followed by digits, so this allows `ascii-snapshots-par`, `ascii-snapshots-par-1`
and `ascii-snapshots-par-21` on that exact domain. Every chunk must match a listed host or pattern.

### Grants: sandboxes for the owner

An admin grant lets one email's account take sandboxes with no payment, through the same rent
flow as a buyer (on the server, as every `/v1/admin` call: Cloudflare blocks them from outside):

```sh
curl -H "Authorization: Bearer $ADMIN_KEY" -H 'content-type: application/json' \
  -d '{"email":"owner@example.com","plan":"starter","count":1}' http://127.0.0.1:8791/v1/admin/grants
```

- Signed in as that email, the app shows the granted plan on sale, even while sales are paused.
  Renting it takes a hold under capacity (a grant skips only the pause) and makes the sandbox at
  once: the hold comes back already paid, so the app opens no checkout and goes straight to
  Computers, where it's getting ready. A grant with a setup starts provisioning immediately.
  Even while paid sales are open, each order must fit the remaining grant while it has room.
- It counts against capacity like a sale: set capacity to cover it (Small 1 unit, Medium 2, Large 4).
- From there it's a paid sandbox: the same machine, joining, sleep, wake, lease and refresh. Its
  subscription renews itself monthly and never reaches Creem; changing it in the app is refused
  (`granted_plan`). Cancelling it in the app stops the renewals: it ends at its period's end as a
  revoke would, and the grant stays, so Resubscribe inside the export window brings the same
  sandbox back on it. After confirmed deletion the place becomes available on a standing grant again.
  A granted Medium or Large includes the work licence, as a paid one does.
- `POST /v1/admin/grants/:id/revoke` ends the plan. The machine stops and the owner
  gets three days to export once the export is available. Older callers may still
  send `{"erase": true}`. This cannot shorten retention.
- `GET /v1/admin/grants` lists grants, how much of each is used, and their sandboxes' states.

### The template

The release script makes it as its last step, once a release is published
(`scripts/release-image.sh`): for every beta until 0.8.0, then for full releases only. The release
is out by then, and nothing in this step changes that. It has 45 minutes for everything: up to 35 to
make the image, the rest to see the last save through and clear up. Its last line says whether new
rentals start from the new image or still from the last good one, or that this isn't certain. By itself, or again:

```sh
scripts/release.sh image <version>
scripts/release.sh image <version> --clear   # makes none, only deletes what an earlier one left at boat
```

`boat-template/build.mjs` does the work:

1. It reads the release's own signed record from its tag, and checks it against the update keys
   pinned in the box.
2. It makes a builder sandbox (no account secrets) whose one-time setup script installs the baseline
   packages, makes the `kuvo` user (no general sudo; boat's `user` home closed to it), downloads the
   Linux pack, checks its SHA-256 and size, installs the outbound rules (`firewall.nft`, checked with
   `nft -c`, and `kuvo-firewall.service`) and `kuvo-rental.service` with its `prepare` and `run`
   helpers, all enabled. The builder starts the rules and checks rootless Docker and Compose.
3. It saves the builder's disk as `kuvo-rental-next`, starts a sandbox from that and installs Kuvo
   there with the command a rental's first start gives (`checkScript`). boat starts the image's services a few
   seconds late, so the check waits up to a minute for the outbound rules. If it fails, the reason names the step.
4. Only then does it save the disk as `kuvo-rental`. boat keeps the image that was there until the
   new one is ready, so the service needs no change, and a failed build leaves the last good one.

However it ends, also with Ctrl-C, it deletes the sandboxes and `kuvo-rental-next`. The builder is the
exception while boat may still be saving it as `kuvo-rental`: it waits up to five minutes to know,
and otherwise leaves it and says so. Where anything is left, the last line gives the `--clear` command. What a build that was
killed left, the next one clears: sandboxes with the label `kuvo-template-build=kuvo-rental`, and that
image. So make one image at a time. Nothing in a rental reaches a feed at its first start: it
installs from the image's release, and its keeper checks for updates later.

**The key.** The step reads its own boat key from the login Keychain of the Mac that ships, as
`Kuvo rental image key`, account `boat`. Without it the step says so and the release is as good as
ever. The key needs these actions and no others: `sandbox.create`, `sandbox.read`, `sandbox.stop`,
`sandbox.delete-own`, `snapshot.read` and `snapshot.write`. It never goes in the image or the service.
A test release (`--test`) uses the made-up `boat-key` in its test folder and never opens the Keychain.
To put it there (it asks for the key, so it's in no command line):

```sh
security add-generic-password -U -s "Kuvo rental image key" -a boat -w
```

By hand, with a key in `BOAT_BUILD_KEY`:

```sh
node account/boat-template/build.mjs --release <version>                  # --name kuvo-rental by default
node account/boat-template/build.mjs --release <version> --print-script   # only check the record and print the script
```

`--keep-builder` leaves the builder to look at after a failure, until the next build.

**Baseline packages** are `BASELINE_PACKAGES` at the top of `setup-script.ts` (the script
`build.mjs` runs), beside the ones the rules and Docker need (`REQUIRED_PACKAGES`). Use
`kuvo-install <package> ...` for extra Ubuntu build packages. rustup and Node install
into kuvo's home without root.

**Coding agents.** The template's setup removes Boat's copies of `claude`, `codex`, `opencode`
and `agy` under `/opt` and `/usr/local/bin`. It runs the stable vendor installers as
`kuvo`, except for OpenCode, which Kuvo installs and checks after the rental joins. A failed vendor install leaves Install available in Accounts.
Kuvo puts these directories first even when Boat restores tools on resume. Grok Build uses
Kuvo's pinned SDK, so the setup leaves both Cursor commands alone.

The template holds the verified release and the service, and nothing of any computer: no Kuvo
home, identity, sign-in, key or user data. At a rental's first start, `prepare` (root) keeps the
settings boat wrote to `/tmp/kuvo-rental.env` in `/var/lib/kuvo-rental/` (readable only by `kuvo`); `run install` installs
Kuvo from the template's release (`kuvo-box install-linux hold`) and runs `kuvo-box install
--rental-join`, which claims the rental with a new computer key and waits for the owner's main
computer to send the invitation; then `run keep` runs the keeper in the foreground. systemd keeps
all of it in one cgroup, so the box can tell when nothing is running
(`KUVO_RENTAL_CGROUP_CONFINED=1`; `--unconfined` leaves it off, and the rental never sleeps).
Docker runs separately in `kuvo`'s user service. A detached container alone does
not keep the rental awake. The service sets `DOCKER_HOST` for Kuvo and its sessions.
See [sandbox security](../docs/architecture/sandboxes-boat.md) for the network and package rules.
Cron is masked on rented computers: its rescue jobs would start a second keeper outside the
service.

### The broker host and the relay's wake

- `nginx/kuvo-sandbox-broker.conf`: `sandbox-broker.kuvo.run` passes `POST /v1/rentals/sbx_…/claim`
  and `…/heartbeat` to the service and answers 404 to everything else. The service applies the
  same rule to requests with that Host. `nginx/kuvo-account.conf` refuses those two routes on
  `api.kuvo.run`, and `POST /v1/rentals/wake-from-relay` everywhere.
- The relay wakes a sleeping rental when it holds a message for it, over the internal Docker
  network `kuvo-custody` (both VPS compose overrides attach it): relay `.env`
  `CUSTODY_WAKE_URL=http://kuvoaccount-custody:8791/v1/rentals/wake-from-relay` and
  `CUSTODY_WAKE_SECRET` = this service's `RENTAL_RELAY_WAKE_SECRET`. The service refuses that route
  when the request carries a proxy's headers, whatever its key.

### Isolation

A rental must never reach another customer's machine, private or metadata addresses, this
service's admin or other routes, or port 25. What enforces it:

- **boat, on the host**: port 25 blocked in every mode, `noEnv` (no account secrets, and a no-env
  sandbox can't act on the account or other sandboxes), each sandbox its own VM, and `inbound:
  boat-only` unless `BOAT_INBOUND=open`. Tested here: the create body (`test/isolation.test.ts`).
- **Root's rules inside** (`boat-template/firewall.nft`): port 25 for everyone; for `kuvo`, the
  user Kuvo and its agents run as (no general sudo), private, metadata, link-local, CGNAT, multicast and
  reserved ranges in IPv4 and IPv6. Applied on every boot and each time Kuvo starts; Kuvo doesn't
  start without them. Checked on the builder with `nft -c`; the template test checks they're
  installed and required.
- **The broker**: on its host only a rental's own claim and heartbeat, each checked against that
  rental's claim or key; with a real boat those two answer on no other name. One rental's claim or
  key does nothing for another (`test/isolation.test.ts`, which fails without the host rule; the
  nginx blocks are checked by the same test). nginx limits the broker per rental, with a loose cap
  per address, in case many machines leave boat from one address.
- **The owner's main computer**: it enrolls only rentals whose hold it took itself, as many as were
  chosen there and within 30 days, and removes only computers it invited as rentals, so the service
  alone can't add or remove someone's computers. What it could still do is in
  `docs/architecture/security.md` (Rented computers).
- **Public anyway**: `api.kuvo.run` and boat's API are on the open web, so their own checks
  (Cloudflare, nginx, sessions, the admin key; boat's key, which no rental has) protect them.

To verify on boat itself (in the acceptance run, from a terminal on the rented computer, as `kuvo`
unless it says root):

1. Kuvo's browser opens a webmail, a shop and an airline's site and uses them; `curl -m 10
   https://example.com` and an `apt-get download` from outside the Ubuntu mirrors work.
2. `nc -vz -w 5 smtp.gmail.com 25` fails, and so does the same to its IP (`dig +short smtp.gmail.com`),
   also as root; `nc -vz -w 5 smtp.gmail.com 587` connects.
3. `curl -m 5 http://169.254.169.254/` and `curl -m 5 http://10.0.0.1/` (and the machine's gateway
   from `ip route`) fail as `kuvo`; DNS still resolves (`getent hosts github.com`).
4. As `kuvo`, `sudo -n true`, `ls /home/user` and `docker -H unix:///run/docker.sock info` fail.
   Check `kuvo-install tree`, `docker compose version` and `docker info` (rootless).
   Repeat check 3 inside a container and verify public HTTPS still works there.
5. `curl -s https://sandbox-broker.kuvo.run/v1/admin/overview` answers 404.
6. Stop and resume it (idle-stop, then open it): `sudo nft list table inet kuvo_rental` shows the
   rules again, and checks 2 and 3 still fail.
7. Make a second, throwaway sandbox with the boat CLI; from the rental, `nc -vz -w 5 <its IP> 22`
   fails, and from it the rental's IP isn't reachable either.
8. `systemd-cgls -u kuvo-rental.service` lists the box, the keeper and an agent's processes, owned by `kuvo`.
9. Ask boat in writing: that inbound policy is host-enforced per sandbox (the docs say so; get it
   for the record); whether sandboxes share outbound addresses; the default `visibility` for a
   personal account; whether `files` contents are ever shown by the API or dashboard; whether
   open mode already blocks private ranges; and which key scopes a create with `files` (and
   `network`) needs (if it's `file.write` or `network.write`, the service key needs them too).

### Acceptance, once the boat key is in

**The owner:**

1. On boat: a paid plan (its trial saves no image), wallet auto top-up, EU location. Make the service key (scopes above,
   a year) and the image's key ("The template").
2. Make the image: `scripts/release.sh image <version>`. Give the VPS
   Manager the service key, the account key (the Vault item `BOAT_SUPER_KEY`) and the template's name.

**The VPS Manager:**

3. Install `nginx/kuvo-sandbox-broker.conf`, the updated `nginx/kuvo-account.conf` and
   `relay/nginx/01-kuvo-common.conf` in the edge proxy; get a certificate for
   `sandbox-broker.kuvo.run` (its HTTP block serves the ACME challenge); `nginx -t`; reload.
4. `docker network create --internal kuvo-custody` if it isn't there.
5. Make two secrets (`openssl rand -base64 48`). In `account/.env`: every `BOAT_*` above with
   `BOAT_LIVE=1`, `BOAT_ACCOUNT_KEY` set to the Vault item `BOAT_SUPER_KEY`, `BOAT_API_BASE=https://boat.dev/api/v1`, `RENTAL_BROKER_URL=https://sandbox-broker.kuvo.run`,
   the first secret as `RENTAL_BROKER_SECRET`, the second as `RENTAL_RELAY_WAKE_SECRET` (a `.env` that
   still has the `BOAT_BROKER_*` names keeps working). In
   `relay/.env`: `CUSTODY_WAKE_URL=http://kuvoaccount-custody:8791/v1/rentals/wake-from-relay` and
   the second secret as `CUSTODY_WAKE_SECRET`.
6. Recreate both containers. The account log says `rental providers configured (boat)`, no `Rentals are off` line,
   and no `Provider boat: …` line naming a key that can't do its part.
7. From outside: `https://sandbox-broker.kuvo.run/v1/admin/overview` and `/health` answer 404;
   `POST https://api.kuvo.run/v1/rentals/sbx_x/claim` and `…/v1/rentals/wake-from-relay` answer 404.
8. Leave paid rentals off in **Sales**. An admin pause of all sales would stop
   licence sales too. Confirm capacity for one more Small, then make a new,
   disposable Small grant for this check. Record its ID for step 14. Never use
   a grant carrying over an existing machine for this check.

**Then the owner checks, in the app (a release with this change, signed in to Kuvo Account):**

9. Plans shows Small on sale (the rest not on sale). Renting it opens the after-payment page
   and the sheet moves on; Computers shows the new computer "Getting ready…".
10. **It joins**: within two or three minutes it's a computer in the setup, Ready (`GET
    /v1/admin/grants` shows its phase `ready`; `boat ls` one sandbox labelled `kuvo-rental`). Time
    it from Rent to Ready, here and for two more made after step 14's erase: each has to be under
    three minutes, and "Taking longer than expected…" must never show. If one takes longer, find
    out what it waited for before changing `SLOW_AFTER` (`src/rentals.ts`, five minutes). On it,
    `/opt/kuvo-rental/media` holds the release the build named.
    Run the isolation checks above from a terminal on it (`sudo -iu kuvo` from boat's shell).
11. **Idle-stop**: close its terminals and conversations. An hour (and up to two minutes more) later
    boat shows it `archived`; Computers still lists it, not Offline.
12. **Wake on open**: open a conversation on it or send it a message. It shows "Starting…" and
    answers within about 30 seconds; the message arrives once.
13. **Keep-alive**: while it works, `boat ls` shows its stop time about two hours ahead, moving on.
14. **Revoke → export → delete**: `POST /v1/admin/grants/<id>/revoke`. It stops within a minute
    and the owner gets the "has ended" mail; `GET /v1/admin/grants` shows phase `export`. Computers
    lists it "Plan ended · 3 days left" (in red on its last day); its page's Export Data saves it to a file and says
    "✓ Saved (…, verified)". Also check the export by `boat` (`GET /sandboxes/<id>/snapshots/latest`
    is `completed` and every download host matches `BOAT_EXPORT_HOSTS`; a refused host is named in
    the account log). Once retention and the final checks finish, verify that
    boat no longer lists it, the phase is `deleted`,
    and the computer leaves the setup.

**The image with each release** (only real boat can show these):

15. Make the image twice (by hand with a key in `BOAT_BUILD_KEY`, or with the Keychain's): the second replaces `kuvo-rental` though the first's
    builder is deleted, and boat then lists one saved image and no sandbox with the label
    `kuvo-template-build`. A rental started from the image doesn't have that label either.
16. While the second is at "Saving it as kuvo-rental…", rent one: it starts, from the earlier image
    (`/opt/kuvo-rental/media/boxes.json`).
17. Stop a build with Ctrl-C at "Starting a sandbox from it…", and one at "Saving it as
    kuvo-rental…": boat lists no sandbox and no `kuvo-rental-next` afterwards, and a rental still starts.
    The second waits for that save first, and what it says last is the image a rental then starts from.
18. Read how long each step took. Making it has to fit in 35 minutes, and all of it in 45, with room to spare.

Every scenario runs here without boat:

```sh
node --disable-warning=ExperimentalWarning --test test/boat.test.ts test/grants.test.ts test/isolation.test.ts test/template.test.ts test/rentals.test.ts
# From the repository root, after `npm ci` in relay/ and account/:
node --disable-warning=ExperimentalWarning --test relay/test/custody.test.ts relay/test/rental-wake.test.ts
# With a debug box built with feature agent-runtime-fixture:
KUVO_BOX_BIN=box/target/debug/kuvo-box node --disable-warning=ExperimentalWarning --test relay/test/rust-rental.test.mjs
```

### The broker's routes

A subscription also says `granted` (an admin's grant: no renewal charge and no Change; Cancel ends
it at its period's end), and with rentals on its sandbox says `exportUntil` (ISO), until when an
ended plan's data can be exported, or null. While its erase is held because it's still its owner's
main computer, the sandbox also says `erasesAt` (ISO), when it's erased anyway; null otherwise. An
ended one says `resumable`: whether Resubscribe brings it back now (its machine kept, its old plan
over for good, and its grant still standing or its plan on sale), apart from whether a new one is on
sale; and `resumesOnGrant`: whether that's on its grant, with nothing to pay.

`GET /v1/rentals/:id/export?format=chunks-v2` (an ended plan's stopped machine, inside its export
window) gives the files the owner's box downloads, whatever provider holds the disk, naming none:
`{format: "chunks-v2", entries: [{name, size, chunks: [{size, sha256, url}]}]}`, each file its chunks'
bytes in order, every chunk checked by its size and lowercase SHA-256, `url` a signed, time-limited
https link. The service checks every provider's manifest whole before passing it on
(`src/export-manifest.ts`: plain unique names, never `README.txt`, sizes that add up, at most 8192
files, 8192 chunks and 1 TiB) and never fetches the bytes. The format must be named.
For `layout: "tar-zstd"`, entries are consecutive snapshot layers. `expiresInSeconds` is the
provider's lifetime for these links when supplied. `inventory` names the latest
snapshot and the signed URL of its final file list. A layer's `sourceId` comes from the original
storage path, which a cloned image keeps even if its snapshot ID changes. Sizes and digests cover the
downloaded bytes. When sealed, each entry carries `seal: {snapshotId, key}` for that layer only.
Only the owning setup's signed-in computer session receives this response. Never log, store or
forward it. Missing or inconsistent seals fail the whole export. Legacy `chunks-v1` still works
for plain exports and receives HTTP 426 `export_update_required` for sealed snapshots.

`GET /v1/rentals/:id`, `POST .../bind`, `POST .../joined`, `POST .../wake` and `GET .../export`
need the owning account's session. The main binds a paid rental to its setup before the machine is
made (or the hold carried its setup), seals a private installer invitation to the claimed guest key
and passes only that opaque invitation through `bind`, then confirms the key after activation.
For a provisional member, a new main can repeat `bind` with `resume:true` for the exact
setup and key, including during `checking_join`. This keeps the disk and leaves the
join pending. While `phase` is `checking_join`, the holder confirms an outstanding
join as usual or sends `POST .../bind {setupId, computerKey, cancelled:true}` after the
main has invalidated the unused invitation. Only the exact pending key can be released.
On its regular rental read a capable holder sends `Kuvo-Rental-Cancel` with the
setup ID. Migration 0037 records support on the registered machine before returning
the key, covering even an invitation still on the way. The service keeps that
identity across restarts until the decision. Without this signal, a failed
unconfirmed machine is remade as before. The older holder can wait up to 25
hours for its reservation to expire. Deploy the account service first, then
the guest image that requires activation, then the app. A previous installer
can start without the activation reply, so a missing reply cannot safely be
treated as a failed installation on that image.

A holder that saw activation includes a receipt sealed to the guest key in
`/joined`. Only a bootstrap heartbeat with `joined:false` can get that
`activation` receipt back. This lets a guest that adopted its signed
membership finish if the main's final reply was lost. The service clears
the receipt on the guest's first joined heartbeat. Regular heartbeat
replies are unchanged.

`POST .../claim` binds a short-lived (30 minutes), single-use claim to one
computer key; `POST .../heartbeat` proves that key with a monotonic nonce over the broker's shared
secret and carries the guest's next wake deadline and whether it has drained. A newer box also
sends `isMain` (whether it's its owner's main computer), signed as the last element of the proof's
array; an older box sends neither, and what was last said stays. While the last heartbeat says
it's main, the erase at the export window's end waits, at most 7 more days, and the owner is
mailed once to open Kuvo. A heartbeat saying it isn't ends the hold,
but a stopped rental can't send one, so the owner's computers end the hold instead (see
`Kuvo-Main-Computer` below). All plans have the same deletion checks, including refunds and
revocations. A fresh billing read can authorize removal only after a further day
following the export window. An open checkout or a queued renewal blocks it.
An unresolved disk check backs off to six hours and alerts the admin after 14 days.
See [retention](../docs/architecture/sandboxes-boat.md).

`Kuvo-Main-Computer: <setupId> <computerKey>` (the key base64url, as `computerKey`) may go on any
signed-in call. It names the computer holding that setup's main now, and the owner's own computers
send it on their account calls (they hold the account's sign-in; a rental never does, and the
bearer authenticates the claim). A rental of this account and that setup whose plan has ended
(inside its export window, or held past it) and that isn't that computer is no longer main: it's
stopped and can't take main back, so the hold ends and the usual deletion checks apply. It never changes a live rental, even asleep, or another setup's;
after a resubscribe only the rental's own signed heartbeat says it's main again. A malformed value
is ignored. A computer sends it only on the relay's word (the holder of a lease that hasn't lapsed),
never from its own records, as one back from away may still take itself for main.

`POST .../wake` with `{"handover": true}` starts a rental whose plan has ended only to hand main
over: one of the owner's computers asks when it can't take main back because this rental took it
while it was away and stopped since (only the rental has what it wrote as main). It's started only
while its last heartbeat said it's main and it's still kept (its export window, or its erase held),
never after a chargeback or a committed deletion; one start at a time (asked again meanwhile, nothing
more), at most one every 30 minutes (429), each for at most 10 minutes, and it's stopped at the next
minute once its own heartbeat says it's main no more (a computer's header naming the new main
doesn't stop it sooner: it runs on until it has heard that one took over). It may do no work, export waits for it to stop again
and nothing about resubscribing changes. Without the field, or once it's no longer main, an ended
rental's wake answers 409 as before.

The heartbeat's reply says,
besides whether it's paid and may work, `idleSleepSeconds`: how long the computer waits with
nothing to do before draining to sleep (3600; null for a provider that can't sleep, so it never
drains). A box told nothing waits an hour (a release before beta.66, 15 minutes). It also says `endsAt` (ms) while a
paid plan won't renew (a scheduled cancel): when its period ends, so that a rental that's its
owner's main computer hands main back while it still runs; null otherwise. The export answer
gives short-lived provider chunk links to the owner during the data window only; the service never
downloads or keeps the files, and the owning computer checks each chunk's length and SHA-256.
If a create can't be confirmed before its claim expires, the broker stops retrying rather than
risk a second machine (recovering such a rental is still by hand). No backups are added.
