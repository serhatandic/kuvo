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

- **The list** is `kuvo_telemetry::catalog`: an enum of events whose properties are typed
  (fixed word lists, capped numbers, registrable domains, Kuvo's own IDs). `catalog::check` runs
  on every event before it's kept, from the box or the app, so nothing unlisted can go; a test
  holds `docs/telemetry.md` to the list (`KUVO_TEST_WRITE_TELEMETRY_DOC=1` rewrites it).
- **Words into the list:** `kuvo_telemetry::classify` turns what the box knows (an error's kind,
  status and text, a tool's name, a provider's id, an integration's name) into a listed word,
  here; the input never leaves. A turn's model goes by its name on the box's price list (the
  same pricing as usage and insights), priced there, else `other`.
- **Where events start:** each computer records its own work through `kuvo_telemetry::record`,
  the process's one hook (like its log), whether or not an app is open. Turns, tools, limits,
  crashes, compaction and asks are gathered in `kuvo_agents` for every agent alike
  (`turn_facts.rs`, fed from the turn runtime); the app's own events come through
  `POST kuvo/analytics/events`, which takes only the app's events on the list.
- **The note comes first:** nothing is recorded before the app has shown the first-launch note
  (`PUT kuvo/analytics` with `noted`), once per setup. Before it the sender keeps nothing and
  writes nothing: the computer's IDs, the queue, the log and the markers are made when sending
  first starts.
- **Who started a turn** is said where its message is handed over (a wake-up, a bot's group, an
  agent's letter, a start another computer's agent asked for, a turn taken up again): the
  hand-over marks the conversation and the turn takes the mark (`kuvo_telemetry::origins`);
  else it's yours.
- **Stalls** name Kuvo's own steps under way (`kuvo_telemetry::steps`): handling a route,
  starting a turn, taking its snapshot, the setup's owner, a round of wake-ups.
- **The switch** is the setup's (`setupAnalytics`: on or off, the note shown, and the setup's random ID), kept
  the way the time zone is. Any computer can change it: a member passes the change to the main
  computer as a forwarded act. A computer whose release doesn't read the kind (it doesn't
  advertise `analytics`) is sent the replica without it, since a released one drops a whole
  replica holding a kind it doesn't know; readers here skip kinds they don't know. Until the
  setup's value reaches a computer, its own switch (`run/analytics/switch.json`) holds; turning
  it off always works there first. Missing is on; unreadable is off.
- **Sending:** one task. Events wait in memory for 3 minutes (or until 100 are waiting) and go
  in one batch; failures and crashes also wait on disk (`run/analytics/queue.jsonl`: 1,000
  events or 1 MiB, 7 days), backing off from 1 second to 5 minutes. At shutdown, what waits gets
  3 seconds. Only 200 and 202 count as sent. What went is appended to `run/analytics/sent.log`
  (a week, at most 1 MiB).
- **Idle:** no timer runs while nothing waits, except the day's summary. Memory and processor
  use are sampled only when the sender is awake anyway, at most every 10 minutes. The stall
  watch ticks four times a second only while an agent's turn runs.
- **Crashes:** a panic marks `run/analytics/crashed` and records `system_crashed` with the
  version and commit, never the message; a run that didn't end cleanly says so next start.
- **Updates:** the keeper runs apart, so the resident reads its record (`run/update.json`,
  `run/update-cannot`) at start and says what's new since it last did.
