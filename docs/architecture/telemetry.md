# Analytics: how events get from a computer to OpenPanel

The published list is `docs/telemetry.md`, written from `box/crates/kuvo_telemetry` (a test keeps
them equal). This page is how events travel and why.

## Ingest: our own small route holds the secret

A box runs on people's own computers, so anything built into it is public. OpenPanel's Track
API (`POST /api/track` on a self-hosted install, `{"type":"track","payload":{"name",…}}`) wants
`openpanel-client-id` and `openpanel-client-secret` from anything that isn't a browser, and it
applies no rate limit to Track. A secret in the box would let anyone write anything to the
project, as much as they like, under any ID.

**Decision:** boxes send to a small ingest route on our own server, beside the relay and the
account service: `POST https://<server>/analytics/v1/batch`. It holds OpenPanel's write-only
client secret, and OpenPanel itself listens only on the server's private network. The route:

- takes `{"events":[{"name","at","properties"}]}`: at most 100 events and 64 KiB a batch;
- checks each event against the same list (the box build exports it as `catalog.json`); an
  event or property that isn't listed is dropped, so the server is a second wall behind the
  box's own check;
- limits each install ID (a token bucket, about 600 events an hour and 5,000 a day) and each
  source address (in memory only: the address is never logged, stored or passed on), and caps
  how many new install IDs one address may start a day, so fake installs can't be minted fast;
- clamps `at` to the last 7 days, so a queue sent late keeps its time and a wrong clock can't
  spread events across years;
- forwards each event to OpenPanel's Track with `profileId` set to the setup ID and a fixed
  placeholder client address, so OpenPanel never sees or stores a real IP (no geo);
- answers `202` when the batch is taken (even if some events were dropped), `400` when it can't
  be read, `413` when too big, and `429` with `Retry-After` when over a limit. The box counts
  only `200` and `202` as sent and backs off on anything else.

**Not chosen:**
- *An OpenPanel client without a secret.* OpenPanel offers that only to browsers, where allowed
  domains (CORS) are the protection; a desktop program has no origin, so it isn't a protection.
- *Signing batches with the computer's own key.* The relay knows that key, so it would tie
  analytics to the identity the relay sees. Install IDs are random and tied to nothing instead.

What this can't stop: someone sending well-formed fake events under fresh IDs, within the
limits. That costs us some noise in the totals, never anyone's data. The server side is part B.

## In the box

<!-- Filled in with the pipeline. -->
