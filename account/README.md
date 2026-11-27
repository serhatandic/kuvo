# Kuvo Account

The service behind Kuvo's hosted sandboxes (cloud Linux computers on monthly plans). It runs as one
Cloudflare Worker with one D1 database and does:

- **sign-in by email code**: an 8-character code, no passwords; the account is made when a code checks out;
- **sessions**: listable and revocable, only their hashes stored;
- **plans and capacity**: Starter, Pro and Max (`src/plans.ts`), units held atomically while someone pays;
- **the waitlist**: in order, mailed when room opens;
- **an admin API**: capacity, pauses and the numbers;
- **automatic pauses** when sign-ups or checkouts spike.

Payments (Creem), the machines (boat) and the app's screens come in later slices; `src/boat.ts`,
`recordSale` and `endSandbox` in `src/sales.ts`, and `CloudflareMailer` in `src/mail.ts` are where they plug in.

## Run it locally

```sh
cd account
npm install
cp .dev.vars.example .dev.vars   # then put two long random values in it
npm run db:migrate               # creates the local D1 database in .wrangler/
npm run dev                      # http://localhost:8787; mail is printed to the log
```

Everything stays local: no Cloudflare account or sign-in is needed, and wrangler's own files go in
`.wrangler/` here. Never run `wrangler deploy` or `wrangler login` from a branch.

## Test it

```sh
npm test          # the scenarios, in the Workers runtime against a local D1
npm run typecheck
```

The tests call the real Worker over HTTP (`test/worker.ts` wires it with a clock they move and a
mail catcher they read). Each test starts on an empty database.

## Settings

| Name | Kind | What |
|---|---|---|
| `SIGNIN_SECRET` | secret | Keys the HMACs of codes, IPs and rate-limit subjects. At least 32 characters |
| `ADMIN_KEY` | secret | The admin API's bearer key. At least 32 characters |
| `PUBLIC_BASE_URL` | var | Where the service is served from (a custom domain or workers.dev) |
| `MAILER` | var | `console` (local only: prints mail) or `cloudflare` (the real sender, not built yet) |
| `MAIL_FROM` | var | The sender address |

A missing or weak value makes every request answer `misconfigured`.

## Routes

All under `/v1`. Errors are `{ "error": "<code>" }` with the codes in `src/errors.ts`, plus
`Retry-After` where waiting helps.

| Route | Who | What |
|---|---|---|
| `GET /availability` | anyone | Plans, prices, which fit now, and whether sales are paused |
| `POST /signin/start` | anyone | `{email}` + `Idempotency-Key` header: mails a code; the same answer for every email |
| `POST /signin/verify` | anyone | `{challengeId, code, label?}`: a session token, making the account if new |
| `GET /me` | signed in | The account |
| `GET /sessions` | signed in | The account's sessions |
| `DELETE /sessions/:id` | signed in | Ends one of them (the current one signs out) |
| `POST /holds` | signed in | `{plan, billing}`: holds the plan's units for 60 minutes |
| `DELETE /holds/:id` | signed in | Releases a hold |
| `POST /waitlist` | anyone | `{plan, email}` (signed in: just `{plan}`): joins the waitlist |
| `DELETE /waitlist` | signed in | Leaves it |
| `GET /admin/overview` | admin | Capacity, used, held and free units, sales by plan, waitlist size, pauses |
| `PUT /admin/capacity` | admin | `{units}`: the units for sale |
| `POST /admin/pauses` | admin | `{reason}`: stops new sales |
| `POST /admin/pauses/:id/end` | admin | Ends a pause (automatic ones too) |

**In production, Cloudflare Access goes in front of `/v1/admin/*`**; the admin key is the second lock.

## The rules, and where they live

- Sign-in (`src/signin.ts`): codes from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ`, typed with any case, spaces
  or hyphens; valid 10 minutes, one use, 5 wrong tries, a new code after 60 seconds (it replaces the
  old one). Stored as an HMAC with `SIGNIN_SECRET`.
- Limits (`src/rate-limits.ts`): 5 starts per email and 20 per IP, 30 checks per IP and 10 waitlist
  joins per IP, every 15 minutes.
- Holds (`src/sales.ts`): one SQL statement takes a hold only if used + new units ≤ capacity and no
  pause is open. Per account: one open hold, three an hour, three sandboxes. A payment always gets its
  sandbox, even after its hold ran out (counted as over capacity).
- Pauses (`src/pauses.ts`): over 20 new accounts or 10 checkouts in an hour, or 3 accounts from one IP
  in a day; boat's alarms arrive in slice 4. Only the admin ends a pause.
- The minute cron (`everyMinute` in `src/app.ts`) marks holds that ran out, tells the waitlist, checks
  boat's alarms, and deletes rate counters whose window ended and codes and sign-up sources older than a day.
