# Usage readings

OpenUsage (MIT, revision 53f70b3) is the reference for reading plans. Kuvo reads
on the computer where someone signed in; neither the desktop app nor another
computer receives the credentials.

| Area | OpenUsage | Kuvo and what we take |
|---|---|---|
| Claude | OAuth usage and profile; separate reset-grant lookup; weekly limits by scope. One read per login, honors 429. | Keep Claude Code as credential owner (a second refresh can sign Claude Code out). Use its full `get_usage` snapshot; turn events fill in gaps but cannot override a fresh full meter. Read the provider's OAuth organization and tier from the signed-in account's profile, or Claude Code's saved OAuth profile on Mac, and map both legacy and current scoped windows. A profile mismatch refuses the reading. |
| Codex | ChatGPT WHAM usage, including header percentages, explicit window lengths, Spark, reset credits. Renew once on 401. | Native account/rateLimits/read for CLI sign-ins, WHAM for OpenCode OAuth. Keep confirmed account proof (#5256), never refresh a CLI's rotating token independently. Use actual duration rather than primary/secondary position, including when only a weekly limit is returned. |
| Cursor | API2 DashboardService current-period usage, plan, credits and Grok Bot; REST usage summary and request-based fallback. Optional data cannot undo a successful usage read. OAuth renewed once on refusal. | Kuvo owns CLI API keys, exchanged for a short-lived access token rather than OpenUsage's own OAuth. Keep that exchange; take the dashboard and fallback mappers, and isolate failures of secondary lookups. A failed exchange, deadline, connection or unexpected response must be distinguishable (#5463). |
| Grok | Billing credits endpoint, settings for plan name, 412 for unavailable plan. | CLI owns the sign-in; read its billing answer, or the same billing endpoint for OpenCode credentials. Read settings hourly when billing omits the plan; keep the plan and credit facts. An explicit team-only quota removes an older personal ring. |
| Antigravity | Plan/project from loadCodeAssist; quota summary daily first, production for missing pools; Argon separate, no guessed buckets. | Read Antigravity again; use its own sign-in, not a Gemini credential. Prefer the summary and known pools; keep an account-scoped local source where the CLI owns its credentials. No separate Google account model. Gemini has no standalone meter in OpenUsage or Kuvo. |
| OpenCode Go, others | Go usage with rolling/weekly/monthly windows, no reset for a truly idle rolling window; entitlement errors separate. Copilot, OpenRouter, Z.ai, Ollama and other providers have individual mappers. | Keep the supported engine credential readers, take the idle-window rule (only zero usage at the full-period placeholder). An ended subscription beats an older active reading. Console OAuth grants name the member and workspace and can read the provider's product field; opaque API keys only prove equality of the same key, not of two different keys issued to one subscription. A saved connection is not proof of a separate subscription. |

## One model, from the reader to every client

- **Windows:** OpenUsage has a progress value and limit, optional duration and
  reset, with a snapshot's capture time. Kuvo's existing `Window` adds a stable
  semantic identity, actual units when given, and source (turn or usage).
  Keep one such model. Unknown values are absent, not zero. Keep the last good
  reading distinct from the latest attempt; report freshness and expiry in one
  place. After reset, show waiting for a reading, not the old percentage.
- **Errors and scheduling:** OpenUsage distinguishes expired sign-in, network,
  invalid response, rate limit and refused request; normal refresh every five
  minutes, stale after two intervals, backoff to one hour, slow secondary
  lookups hourly. Take these categories and the distinction between primary
  and optional requests. Use a single refresh schedule, bounded calls and
  Retry-After (including forced refresh). Keep provider-specific minimum
  intervals where the maker asks for them. Legacy Antigravity also retains its
  conservative per-endpoint pause when another computer or host can supply a reading. Kuvo only reads on demand and at
  known deadlines, rather than polling every signed-in computer forever.
- **Several accounts/computers:** OpenUsage stores one snapshot per account.
  Kuvo must also admit accounts and share readings over the relay. Keep all
  sign-in locations for actions, but use one trail per confirmed account and
  semantic window. Do not let duplicate sign-ins overwrite one another.
  Merge already accepted snapshots by newest still-valid reading; an expired
  or stale snapshot cannot block a valid new one (#5385). Keep corroboration
  for dubious local observations, and the notice deduplication/pace trail
  which OpenUsage does not need. Never assume a match for unknown identities.
- **Views:** OpenUsage derives its dashboard and menu from the same snapshots.
  Kuvo already assembles account rows, card words, Ledger meters and menu
  rings in the resident (#5348, #5357). Keep that contract, use the same
  accepted reading/freshness/error state in every projection, and retain old
  fields for mixed versions. The app draws; it doesn't read or merge usage.

Tests use only stand-in maker replies and scratch homes. A provider refusing an
identity, a missing response field, a stale/reset window, and a duplicate
sign-in on two or three computers are separate scenarios.

### Desktop app follow-up

The existing `data.rows`, `rail`, `card`, `rings` and `usage.meters` fields
remain. Each Ledger meter now also has `state` (fresh, stale, expired) and,
when it represents a plan window, `window` (the window's ID). The
rail and at-work menu rings also carry `state`, `readAt` and
`freshUntil` as optional compatibility-safe fields. Its
`freshForMs` is a compatibility countdown, not another calculation. Use
these with the supplied card words; do not recompute usage from individual
`accounts`. For a sign-in action, use `row.usage.problemOn` (computer key,
name, provider, here) to open that computer's Accounts, and fall back to
the existing action on older computers. The old `problem.kind` stays;
`problem.reason` adds the specific failure, while the card and Ledger
already carry the words. The same account may have more than one sign-in
on a computer: keep those for actions, show distinct computer names.

Antigravity's current agy credentials are owned by agy. Where it doesn't
offer an account-scoped quota source, Kuvo says that its usage isn't
readable on this computer yet. Live verification needs a signed-in test
account or the user's confirmation; no real credential was used for these tests.
Until agy supplies its maker account identity, Kuvo cannot safely merge an
opaque agy sign-in across computers. Claude Code still owns its sign-in;
its idle grant check does not launch a CLI solely for a reset deadline. A limits feed opened by a client can request a full reading when a known account has no reading, only turn data or stale limits. On Mac, the provider profile fields known to Claude Code may lag an upgrade; if absent, the native CLI's plan remains a fallback.
