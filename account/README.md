# Kuvo Account

The service behind Kuvo's hosted sandboxes (cloud Linux computers on monthly plans) and the work
licence. It's a small Node server with one SQLite file, run in its own capped container on the
VPS beside the relay. It does:

- **sign-in by email code**: an 8-character code, no passwords; the account is made when a code checks out;
- **sessions**: listable and revocable, only their hashes stored;
- **plans and capacity**: Starter, Pro and Max (`src/plans.ts`), units held atomically while someone pays;
- **payments through Creem**: checkouts, webhooks (signature checked, repeats ignored, the state
  always read back from Creem's API), renewals, failed payments, cancelling, plan changes,
  chargebacks and the billing portal;
- **the work licence**: $12 a month or $120 a year per person, included with Pro and Max;
- **the waitlist**: sign-ups from the website or the app, mailed in order when room opens;
- **release lists** (launch, Windows, Linux): sign-ups from the website, for one mail when that
  release is out, with a one-click unsubscribe;
- **anonymous analytics ingest**: a catalog-checked, rate-limited route to our self-hosted OpenPanel;
- **an admin API**: capacity, pauses, flags, alerts and the numbers.

The rental development broker is described below; production machines are not enabled yet.

## Run it locally

Node 24 or later; no dependencies to run, TypeScript only to typecheck.

```sh
cd account
npm install            # typescript and @types/node, for npm run typecheck
cp .env.example .env   # then fill in SIGNIN_SECRET, ADMIN_KEY and the Creem values
npm run dev            # http://localhost:8791, data in ./data, mail printed to the log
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

From the environment (`.env`; see `.env.example`). A missing or weak value stops the service at
start, with every problem listed.

| Name | What |
|---|---|
| `SIGNIN_SECRET` | Keys the HMACs of codes, IPs and rate-limit subjects. At least 32 characters |
| `ADMIN_KEY` | The admin API's bearer key. At least 32 characters |
| `PUBLIC_BASE_URL` | Where the service is reached (`https://api.kuvo.run`); links in mail use it |
| `ADMIN_EMAIL` | Gets alerts. Optional |
| `MAILER`, `MAIL_FROM`, `RESEND_API_KEY` | `console` (local: prints mail) or `resend`; the sender, e.g. `Kuvo <no-reply@mail.kuvo.run>` |
| `CREEM_MODE` | `test` (test-api.creem.io) or `live` (api.creem.io) |
| `CREEM_API_KEY`, `CREEM_WEBHOOK_SECRET` | From Creem's dashboard, Developers |
| `CREEM_PRODUCTS` | Creem's product id for each thing sold: `starter_monthly=prod_…,…,licence_yearly=prod_…` (all eight) |
| `CHECKOUT_SUCCESS_URL` | Where Creem sends the buyer after paying |
| `TURNSTILE_SECRET` | Checks the website's waitlist form with Cloudflare Turnstile. Empty: no check |
| `WEBSITE_ORIGINS` | The website's origins, whose pages may post to `POST /waitlist` (CORS). Default `https://kuvo.run,https://www.kuvo.run` |
| `WEBSITE_URL` | The website, for links in mail and the page an unsubscribe link lands on (`/unsubscribed/`). Default `https://www.kuvo.run` |
| `SPIKE_NEW_ACCOUNTS_PER_HOUR`, `SPIKE_CHECKOUTS_PER_HOUR` | Alert lines (20, 10) |
| `SPIKE_ACCOUNTS_PER_IP_PER_DAY` | Flags an IP and its accounts (3) |
| `DISPUTES_PAUSE_PER_DAY` | Pauses sales (3) |
| `TRUST_PROXY` | `1` behind nginx: the client's address is in `X-Real-IP` |
| `PORT`, `HOST`, `DATA_DIR` | `8791`, `0.0.0.0`, `./data` |
| `BACKUP_AGE_RECIPIENT`, `BACKUP_DIR`, `BACKUP_KEEP` | For the backup command: the age public key, where backups go (`./backups`), how many to keep (14) |

**In Creem:** make the eight products (each plan monthly and yearly, and the licence monthly and
yearly) and set the webhook URL to `https://api.kuvo.run/v1/webhooks/creem`.

## Routes

All under `/v1`. Bodies are JSON sent as `Content-Type: application/json` (anything else is
refused, so no other site's form can post them). Errors are `{ "error": "<code>" }` with the codes
in `src/errors.ts`, plus `Retry-After` where waiting helps.

| Route | Who | What |
|---|---|---|
| `GET /availability` | anyone | Plans, prices, which fit now, the licence's price, whether sales are paused, and which prices are launch prices (`launchPrice`, from `src/plans.ts`: kept by whoever subscribes at it while they stay subscribed) |
| `POST /signin/start` | anyone | `{email}` + `Idempotency-Key` header: mails a code; the same answer for every email |
| `POST /signin/verify` | anyone | `{challengeId, code, label?}`: a session token, making the account if new |
| `POST /waitlist` | anyone | `{plan, email, turnstileToken}` from the website (the sandbox waitlist), or `{list, email, turnstileToken}` with `list` one of `launch`, `windows`, `linux` (a release list): joined at once, nothing mailed, the same answer whether or not the address was on the list. Signed in: `{plan}` or `{list}`. The one route the website's pages call (CORS for `WEBSITE_ORIGINS`) |
| `GET /waitlist/confirm` | a link mailed before single opt-in | A page saying the person is on the list (migration 0005 counted them) |
| `GET /unsubscribe?token=` | the link in a release list's mail | Takes that address off that list and redirects to `WEBSITE_URL/unsubscribed/` |
| `POST /unsubscribe?token=` | the mail app | The same, as RFC 8058's one-click unsubscribe (`List-Unsubscribe-Post`) |
| `POST /webhooks/creem` | Creem | Its events, `creem-signature` checked |
| `GET /me` | signed in | The account |
| `GET /sessions`, `DELETE /sessions/:id` | signed in | The account's sessions; ending one (the current one signs out) |
| `POST /holds` | signed in | `{plan, billing}`: holds the plan's units for 60 minutes and opens its Creem checkout (`checkoutUrl`) |
| `GET /holds/:id` | signed in | `{id, state}`: how the account's own checkout stands (a hold's id, or a licence's `requestId`): `pending`, `paid`, `cancelled` or `expired` |
| `DELETE /holds/:id` | signed in | Releases a hold |
| `DELETE /waitlist` | signed in | Leaves it |
| `GET /subscriptions` | signed in | The account's subscriptions and their sandboxes |
| `POST /subscriptions/:id/cancel` | signed in | Cancels at the end of the paid period |
| `POST /subscriptions/:id/change` | signed in | `{plan, billing}` (a licence: `{billing}`): an upgrade now, anything else at the next renewal |
| `POST /billing/portal` | signed in | `{url}`: Creem's portal (card, invoices, cancel, renew) |
| `GET /licence` | signed in | Whether the account has the work licence, and through what |
| `POST /licence/checkout` | signed in | `{billing}`: opens the licence's Creem checkout; refused with `sales_paused` while a pause is open |
| `GET /admin/overview` | admin | Capacity, used, held and free units, sales by plan, licences, chargebacks, waitlist, release lists, pauses, flags, alerts |
| `PUT /admin/capacity` | admin | `{units}`: the units for sale |
| `POST /admin/pauses`, `POST /admin/pauses/:id/end` | admin | Stops new sales with `{reason}`; ends a pause (automatic ones too) |
| `POST /admin/flags/:id/end` | admin | Lifts a flag before its day is up |

`GET /health` answers `ok` for the container's health check.

Installed boxes read these answers and drop fields they don't know, so add fields freely. Add a new value knowingly: a box that doesn't know a plan's `id` or `currency` leaves that plan out of Plans, shows an unknown sandbox `state` as `starting` ("Getting ready") and an unknown `pendingPlan` or `pendingBilling` as none, and refuses the whole answer for any other new value (a subscription's `kind`, `billing` or sandbox `plan`, a hold's `state`, `sales`). A new sandbox state should be a passing one: older boxes show "Getting ready" for as long as it lasts.

## The rules, and where they live

- **Sign-in** (`src/signin.ts`): codes from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ`, typed with any case,
  spaces or hyphens; valid 10 minutes, one use, 5 wrong tries, a new code after 60 seconds (it
  replaces the old one). Stored as an HMAC with `SIGNIN_SECRET`.
- **Sessions don't expire** (`src/sessions.ts`): a desktop app stays signed in until the person
  signs that computer out, from it or from any other (they're listed with their last use and can
  be ended one by one). Only a token's SHA-256 is stored.
- **Limits** (`src/rate-limits.ts`): 5 starts per email and 20 per IP, 30 checks per IP, 10
  waitlist joins per IP and 5 licence checkouts per account, every 15 minutes; one inbox gets at
  most 10 codes a day, from however many IPs; nginx has its own per-route limits in front.
- **Holds** (`src/sales.ts`): one SQL statement takes a hold only if used + new units ≤ capacity,
  no pause is open, and neither the account nor its IP is blocked or flagged. Per account: one
  open hold, three an hour, three sandboxes. The decision and the insert are one statement in a
  transaction, and SQLite runs one at a time, so two buyers can't both take the last units (the
  parallel-holds test checks it).
- **Payments** (`src/billing.ts`, `src/creem.ts`): the hold's id is the checkout's `request_id`
  and in its metadata. A webhook is checked and then only names what to read back from Creem; a
  repeat (same event id) is ignored. Read-backs of one subscription run one at a time, so events
  and answers arriving out of order still end at Creem's latest state. A sandbox exists only once
  Creem says `active` (a trial has paid nothing). A paid checkout always gets its sandbox, even after its hold
  ran out (counted and shown as over capacity). Renewals move the paid period on; a failed
  payment keeps the sandbox running and mails a portal link; when Creem gives up (`unpaid`,
  `canceled`) the sandbox stops and is mailed about, and paying within the window brings it back.
  Cancelling runs to the end of the period. Upgrades run at once and Creem charges the prorated
  difference; downgrades and monthly↔yearly switch Creem's product with no proration and take
  effect on the sandbox at the next renewal, so there's never a refund. The minute job reads back
  any subscription whose period ended an hour ago without word.
- **Chargebacks**: a dispute blocks the account from buying again, stops that sandbox at once
  (it never comes back) and cancels its billing.
- **Refunds** follow Creem's state, like everything else: a full refund ends the subscription
  there, and so the sandbox; a partial (goodwill) one leaves both running.
- **Spikes and pauses** (`src/spikes.ts`, `src/pauses.ts`): only checkouts created at Creem count.
  3 accounts checking out from one IP in a day flag that IP and those accounts for a day (their
  holds and licence checkouts are refused; nobody else is). Over 10 checkouts, or over 20 new
  accounts checking out, in an hour only alert the admin (mail at most once an hour, and on the
  overview). 3 disputes in 24 hours pause all new sales; so do the admin's switch and (slice 4)
  boat's alarms. Only the admin ends a pause.
- **Waitlist** (`src/waitlist.ts`): single opt-in. Website joins pass Turnstile (when
  `TURNSTILE_SECRET` is set) and count at once. A website join only adds an address that isn't on
  the list (even one already mailed stays as it is: only the signed-in app changes a plan or joins
  again) and mails nothing, so every address gets the same answer as fast; it hears of room the
  next time some opens. When room opens, entries are mailed in order, counting each one's plan
  against the free units; a signed-in join while there's room is mailed at once.
- **Release lists** (`src/release-lists.ts`): the same checks and limits as the waitlist's website
  joins, one entry per address and list, never mailed when room opens. Each list gets one mail when
  its release is out (`releaseOutMail` in `src/mail.ts` renders it; sending it to a list is not
  built yet), with an unsubscribe link and `List-Unsubscribe` headers. The link's token is the
  address (base64url, so readable) and list signed with `SIGNIN_SECRET` (nothing stored; changing
  that secret ends old links; nginx keeps no log of it), and opening it takes the address off at once: each list gets one mail, so a mail scanner
  opening it after delivery takes off nothing still to come.
- **The minute job** (`everyMinute` in `src/app.ts`, on a timer in `src/server.ts`): holds that
  ran out, subscriptions to read back, boat's alarms, and old rows.
- **Storage** (`src/db.ts`): one SQLite file (`DATA_DIR/account.sqlite`) through Node's
  `node:sqlite`, WAL mode, `migrations/` applied in order at start.

## Deploy it beside the relay

The same shape as `relay/`: a sparse checkout of the repo on the VPS with `account/` in it, its
own `.env` (never committed), a container capped at half a CPU and 256 MB, reached only through
the edge proxy on its own network.

Once:

```sh
cd /root/projects/kuvo-link            # the relay's sparse checkout
git sparse-checkout add account docs box/resources/usage/pricing
cd account
cp .env.example .env                   # fill in; add COMPOSE_FILE=docker-compose.yml:docker-compose.vps.yml
chmod 600 .env
mkdir -p backups && chown 1000:1000 backups
docker network create edge-kuvoaccount
docker network connect edge-kuvoaccount <the edge proxy's container>   # or add it to its compose file
```

The edge project provisions the `edge-kuvoaccount` network in `scripts/create-networks.sh`.
The server blocks in `nginx/kuvo-account.conf` use the shared http-level settings in
`../relay/nginx/01-kuvo-common.conf`, the edge listen and TLS includes, and Let’s Encrypt
certificates (the edge mounts `data/letsencrypt` at `/etc/letsencrypt`). HTTP serves ACME
challenges and redirects to HTTPS. In Cloudflare:
`api.kuvo.run` proxied (orange cloud), SSL mode Full (strict); protect `/v1/admin/*` with Zero Trust.

To start or update:

```sh
cd /root/projects/kuvo-link && git pull --ff-only
git sparse-checkout add docs box/resources/usage/pricing  # also for existing installs
cd account
docker compose build account && docker compose up -d --no-deps --force-recreate --wait account
```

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
- Set the agreed OpenPanel retention (raw events 30 days, daily totals 13 months) and verify a
  test event and its properties in the dashboard before opening ingestion to release builds.

The account service returns 202 with accepted/dropped event counts and dropped property count,
400 for malformed batches, 413 for oversized batches, and 429 with Retry-After for quotas.
Each install gets token buckets of 600 events/hour and 5,000/day; each address gets
6,000/hour and 50,000/day, including rejected events, and may introduce at most 50 new
install IDs per rolling day. Four batches can deliver concurrently. The address is keyed by a
random, process-local HMAC, never stored on disk or forwarded. Inactive limiter entries expire
after a day; maps have hard caps. It sends only the validated payload, with the setup ID as
OpenPanel's profile ID, `platform` from `os`, `event_schema_version` from `schema`,
and a clamped timestamp plus a fixed placeholder address for OpenPanel. Frame names must be
known Kuvo steps and model names must be in the server's shipped price snapshots: new public
model names can be dropped until the server is updated. Domain checking follows the
box’s bounded host-label and country-suffix approximation, not a complete public suffix list. No client headers are forwarded.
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

Emails; account ids; hashed sessions; Creem customer and subscription ids, products and states;
plan and sandbox states; HMACs of IPs (rate limits for 15 minutes, checkouts for the per-IP
rule, flags for a day); waitlist emails until they buy or leave; release list emails until they
unsubscribe or 12 months after launch (that clean-up is not built yet: it's done by hand). No card
data (Creem holds it), no conversations or files.

## Boat rentals (development broker)

The account service has an opt-in lifecycle broker. It reconciles paid subscription rows to
provider machines and stores the provider ID, bootstrap claim, guest key, deadline revision,
wake demand and stopped-disk dates in SQLite. It uses only lifecycle calls. The existing
account bearer is not a guest credential. With no Boat settings, billing works as before.

**Do not enable sales yet.** The provider base is intentionally restricted to loopback in this build. The stand-in exercises the lifecycle, and the scratch Rust guest uses the normal installer path, a bounded paid lease and a real admission/drain fence. A signed open intent wakes an away rental without holding a message; the nearest computer reports the starting state until the guest reconnects. Production enrollment activation, provider acceptance, and the isolation checks below are still required.

Setup for the eventual provider acceptance test:

- `BOAT_API_BASE`: explicit REST base URL; currently only loopback is accepted. After the remaining
  safety gates land, use the documented `https://boat.dev/api/v1`.
- `BOAT_API_KEY`: create a scoped, expiring key in Boat, with only sandbox list/read/create,
  update, resume, stop and delete, network policy configuration, limits read and snapshot
  manifest read for export. No commands, agents or live file access. Keep it only in the account service. Rotate through the service environment.
- `BOAT_BROKER_URL`: a distinct HTTPS broker endpoint, proxying only the claim and heartbeat
  paths for guest networks; do not expose the rest of the account API there.
- `BOAT_BROKER_SECRET`: at least 32 random characters, stable across restarts; separate from
  the sign-in HMAC secret. Rotation requires a coordinated guest-key migration.
- `BOAT_RELAY_WAKE_SECRET`: at least 32 random characters; share only with the relay as
  `CUSTODY_WAKE_SECRET`. Restrict `/v1/rentals/wake-from-relay` to the private relay network.
- `BOAT_EXPORT_HOSTS`: comma-separated exact hostnames allowed in short-lived signed snapshot download URLs. Confirm the provider's actual download hosts before enabling exports.
- `BOAT_TEMPLATE`: name of a saved Ubuntu template containing the signed Rust box and keeper,
  enabled to start through systemd. Supply the create-time `KUVO_RENTAL_ID`, `KUVO_RENTAL_CLAIM` and `KUVO_RENTAL_BROKER` to the template service, run `kuvo-box install --rental-join` as its pre-start command before starting the keeper; **no** account sign-ins, provider keys, user data or identities in the template.
- `KUVO_RENTAL_CGROUP_CONFINED=1` in the guest service: set **only** once the template/host has been verified to contain every workload (including detached jobs, Docker and systemd scope creation) within the guest service's private cgroup subtree. Without that guarantee the guest conservatively stays awake. Verify the Linux process census, drain and provider stop/resume on the actual template.
- `BOAT_NETWORK_ALLOW`: comma-separated host-enforced outbound allowlist for the broker,
  relay, signed update feed, and permitted Internet services. Create uses `noEnv`, private
  visibility, allowlist outbound and Boat-only inbound. Confirm the actual policy excludes other
  tenants, the broader account/control APIs and port 25 even for guest root. A distinct broker
  origin/path restriction at the host/reverse proxy is still required; an allowlist alone does not
  separate account routes on the same origin.
- In Boat's dashboard: confirm EU location, reseller permission, plan sizes (small/default/large),
  stopped snapshot refresh and retention and start quotas/overages. Enable wallet top-up and
  keep sales paused until isolation and the cold wake timing have been verified. Confirm Creem's
  written compute approval and the paid products and webhooks listed above.

`GET /v1/rentals/:id`, `POST .../bind`, `POST .../joined`, `POST .../wake` and
`GET .../export` require the owning account session. The main binds a paid rental to its
setup before provisioning, then confirms membership after enrollment. `POST .../claim` binds a short-lived rental claim to one computer's X25519 key;
`POST .../heartbeat` authenticates a monotonic nonce and deadline revision using the shared
secret with that key. The Rust main obtains its normal installer code, seals it to the claimed guest key and passes only an opaque encrypted invitation through `bind`. It confirms the key after observing it in the accepted roster. The export endpoint returns short-lived provider chunk
URLs to the owner only during the data window; the service does not download or store the files. The owning Rust computer can download the complete base-plus-increment chain and inventory into its private exports folder, checking each chunk's length and SHA-256 before publishing the folder. This is a verified archive bundle, not a reconstructed filesystem. Confirm that the provider exposes a complete signed chain, including after snapshot compaction; incomplete manifests are rejected rather than delivering a misleading export.

A configured, already-enrolled Rust resident can renew its paid lease and mirror wake/check deadlines using its existing computer key. The `kuvo-box install --rental-join` bootstrap obtains the invitation before the keeper starts, using the existing enrollment path and retaining the claimed computer key on disk. The main enrollment driver is enabled only on a scratch box with `KUVO_TEST_RENTAL_BROKER=1` and `KUVO_TEST_ACCOUNT_URL`. The guest fences new work before reporting safe to stop and observes a broker wake generation before reopening admission; it denies work after the paid lease ends, and the main removes the ordinary setup membership after the export deadline. An awakened guest refreshes release announcements before participating in normal signed fleet updates. If provisioning cannot
be confirmed before the bootstrap claim expires, the broker stops retrying new creates rather
than risk duplicate machines; recovering such an unjoined claim still needs implementation. No recovery backups
are added by this broker.

Local scenario (no provider account needed):

```sh
node --disable-warning=ExperimentalWarning --test test/rentals.test.ts
```

Cross-service custody scenarios (from repository root, after locked dependencies in `relay/` and `account/` are installed):

```sh
node --disable-warning=ExperimentalWarning --test relay/test/custody.test.ts relay/test/rental-wake.test.ts
# With a debug Rust box built with feature agent-runtime-fixture:
KUVO_BOX_BIN=box/target/debug/kuvo-box node --disable-warning=ExperimentalWarning --test relay/test/rust-rental.test.mjs
```
