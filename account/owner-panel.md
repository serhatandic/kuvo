# Owner panel deployment

**Sales** has two switches: new paid rentals, and the work licence. Each opens and closes alone. Both start closed on a fresh database, even with everything configured. On startup `src/owner-settings.ts` closes either sale if its payment mode changed or it can no longer open. Check both switches after a configuration change. Keep new paid rentals **off** for the public beta. The panel uses the existing admin overview and account sessions. The browser never needs the API key.

## Account container

- Set `PUBLIC_BASE_URL=https://api.kuvo.run`, `TRUST_PROXY=1`, `MAIL_FROM` and [mail credentials](README.md#switching-mail-providers) for `MAILER=resend` or `MAILER=ses`. Keep the existing `SIGNIN_SECRET` and `ADMIN_KEY` private.
- Set `OWNER_EMAIL` to the single owner's verified mailbox. `ADMIN_EMAIL` still receives alerts and grants no access. Leaving `OWNER_EMAIL` empty disables browser sign-in. Changing it immediately disqualifies sessions for the previous address on restart.
- Set `TURNSTILE_SITE_KEY` and the matching `TURNSTILE_SECRET`. Allow `api.kuvo.run` on the existing widget and keep the website hostnames for the waitlist. The browser sign-in page requires both keys and a mail provider. The [widget CSP](https://developers.cloudflare.com/turnstile/reference/content-security-policy/) applies only to the first step.
- Keep `OWNER_TEST_RENTALS=0`. With `CREEM_MODE=test` the server refuses to open either switch. Setting `OWNER_TEST_RENTALS=1` explicitly allows the owner to open them **only for that account**. The override itself opens nothing. Test checkout stays closed to everyone else. Grants skip checkout entirely. Even with payments in test mode and the override off, a grant holder can start a real machine for testing. The provider bills Kuvo for that machine. Switching payment modes or removing the override in test mode closes both switches at startup. Losing the provider configuration closes only rentals.
- Keep the broker and provider environment configured for existing computers. `BOAT_LIVE` controls the provider. The rentals switch closes new sandbox checkouts and never the licence. A checkout given out before it closed can still be paid and gets its sandbox; you’re told by mail each time. The licence switch needs Creem’s live key, its webhook secret and the two licence products, and no provider. An owner-issued grant still works within provider and capacity limits. Only a grant covering the entire request can start a rental while paid sales are off.
- Back up the database immediately before upgrading. `src/db.ts` applies [migrations](migrations/) in order and advances SQLite's user version with each one. Earlier account builds refuse a newer SQLite user version. Use the matching backup for a rollback before taking writes. After the first sale a restore would lose it: fix forward instead. Never lower the version by hand.

## Reopening after failures

The paid rentals switch keeps its setting during a failure pause. If it is on, **Turn off paid rentals** keeps sales closed even after someone ends the pause through the admin API. Turning the switch off leaves the pause in place.

When paid rentals fail for two different accounts within 24 hours, the service pauses new rental sales across providers. Sales shows the reason and start time in UTC, each recorded failure and its refund status. Confirm the cause is fixed before using **Reopen paid rentals**. This opens the switch and ends only that failure run across providers. Other pauses still apply, including separate provider refusals. The licence stays on sale through all of this. Enough payment disputes, or a pause from the admin API, stop both. A stale form cannot end a later run. The test payment restrictions still apply. The panel never requests a refund.

## Release email

**Release email** sends "Kuvo is out" to everyone who signed up for it. How it works and its settings are in [README.md](README.md#the-release-email).

1. Check the sending domain and available capacity. For Resend check the plan and current usage. For Amazon SES check production access, the rate per second and the rolling 24-hour quota in the sending region. The SES panel counts only release sends, including unconfirmed attempts. Set `RELEASE_MAIL_PER_MINUTE`, `RELEASE_MAIL_PER_DAY` and `RELEASE_MAIL_PER_MONTH` below the available capacity and leave room for sign-in codes.
2. Put the release and the website's download pages online first.
3. **Send me a test** mails all three versions to `OWNER_EMAIL`. Press the button in each: it must lead to a download.
4. **Send to … people…** shows the number, who gets which email and how long it takes, and asks once more.
5. While it runs the page shows sent, left and failed. **Pause** and **Go on** work at any time. It goes on by itself after a restart.
6. **Try again** applies only to definite refusals. An unconfirmed email may have arrived. Switching providers leaves those addresses alone. If SES stops sending, fix the account or key while the service waits to try again.

## Edge

Use the [account nginx configuration](nginx/kuvo-account.conf). It routes the panel, web sign-in and admin API together on HTTPS and refuses them over HTTP. Keep those routes off the broker host.

Validate the staged edge configuration with `nginx -t` before reload. Bypass caching for these paths and exclude them from request logging, tracing, body capture, analytics and log exports. Never forward cookie values, authorization headers, form fields or mail codes to logs.

## Cloudflare Access

After approval, use [Access → Applications → Add an application → Self-hosted](https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/self-hosted-public-app/). Add two public hostnames to the **same** application, both on proxied `api.kuvo.run`, with paths `admin` and `v1/signin/web`. The [parent path covers its children](https://developers.cloudflare.com/cloudflare-one/access-controls/policies/app-paths/). A wildcard alone misses the parent. Check that no narrower rule bypasses the policy.

Use one Allow policy with Include → Emails set to the exact owner email. Require MFA at the identity provider. Set the application session to 12 hours or less. Leave other identities denied. Preserve the separate `/v1/admin/*` automation policy. Leave app sign-in, webhooks, waitlist, analytics and broker traffic outside the browser policy.

## Verify after rollout

1. Check Access on `/admin`, `/admin/rentals`, `/admin/health` and `/v1/signin/web`. After passing Access, a signed-out panel request must return 404. The automation key alone must also get 404 there.
2. Open `https://api.kuvo.run/v1/signin/web`. Use the owner's email and code. The host-only cookie lasts at most 12 hours. Sign out to revoke it. The app's sign-in and `/v1/admin/overview` automation keep their own credentials.
3. Check Sales says “New paid rentals are off. Grants and checkouts already opened still start.” and “The work licence is not on sale”. Public `/v1/availability` must say `sales: paused` with each plan unavailable and paused. A signed-in grant holder should see only the granted size available, up to the remaining grant and capacity. Keep paid sales off. Existing claimed computers still run, sleep, wake and export. Checkouts already issued by Creem cannot be withdrawn here. One paid later still gets its sandbox, and the owner is mailed. A payment for a checkout that was never given out, or from before 0027, waits until paid rentals reopen.
4. Feedback counts begin with the upgrade. They use anonymous minute totals for the last 24 hours, 7 days and 30 days. The existing private mail retry queue is never read by the panel. No message text or contact details enter the counters.
