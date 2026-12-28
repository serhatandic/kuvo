# Bring bots into Kuvo

A computer reads its own local folders or a ZIP the person picked. Import is an explicit choice,
not a sync; the original files are never modified. The app only draws what the box says: known
sources, a folder/file picker, the preview, the background run and each bot's live follow-ups. The
feature name is `bots.import`. Use it only on a computer advertising that name.

## Routes

All routes require a desktop client. Send them to the computer holding the source and creating the
bots, not another computer in the setup.

| Method and path | Request | Answer (200) |
|---|---|---|
| GET `kuvo/bot-import/sources` | none | `{sources: [{source, name, path}]}` |
| POST `kuvo/bot-import/preview` | `{source, path?}` or `{sources: [{source, path?}]}` (1 to 8) | `{token, source?, sourceName?, groups, bots, upToDate?, nothingNew?}` |
| POST `kuvo/bot-import/apply` | `{token, firstRun?, bots: [{key, decision}]}` | `{run, bots}` |
| GET `kuvo/bot-import/run` | optional `?open=1` | `{run}` (or `{run: null}`) |
| GET `kuvo/bot-import/run/events` | none | NDJSON stream of `{run}` frames |
| POST `kuvo/bot-import/run/retry` | `{key}` | `{run}` |
| POST `kuvo/bot-import/run/done` | none | `{ok}` |
| GET `kuvo/bot-import/reminders` | none | `{reminders: [{bot, name?, look?, title, items: [need]}]}` |
| POST `kuvo/bot-import/reminders/dismiss` | `{bot}` | `{ok}` |

`upToDate` is `{count, label, bots: [{key, name, look?, sourceName}]}` for bots already current in
Kuvo; `nothingNew` is a single quiet line when every bot found is up to date.
A reminder need is `{kind, name, title, action, label?, state, bots?}`. The reminder routes are the
feature `bots.import.reminders`.

Source is one of `hermes`, `open-claw`, `open-maus-bot`, `open-bot`, `grok-bot`, or `file` for a ZIP
the person picked: the box recognises a Grok Bot export or an OpenBot transfer by what it holds and
answers its `source`.
A path is an absolute path on that computer. If absent, use the detected source of that kind.
The Grok export always needs a selected ZIP. The app can obtain the bundled export skill from
`GET kuvo/marketplace/skills/kuvo-export` (the `SKILL.md` entry in `files`, base64 encoded), for
download or copy to Grok Bot. The sources route only checks directory existence; call once on
onboarding, not on a timer. No installation, indexing or model work starts for it.

Several sources preview together: each is a group, in the order asked, titled "OpenClaw · 3 bots"
with its history note said once ("Past chats stay in OpenClaw. Its memories keep what it learned.",
or "Past chats come over as conversations." for an OpenBot transfer holding chats). A source that
can't be read is a group with its `problem` and no bots, while the others preview; asked alone, it
refuses the preview as before. `source` and `sourceName` are said when one source was read. `bots`
is every group's bots in order, each `key` unique across the preview. The box picks a deterministic
`look` (color, shape, face) for every bot at preview and reuses that exact look when the bot is
created, so preview, sidebar, run, modal and chat always show the same face.

Preview is a single in-memory snapshot and has no side effects. A second preview replaces it;
the token expires after 15 minutes and is used once. Apply uses this exact snapshot, not a re-read
of changed originals. All errors before application return a plain message, normally 400 or 403.
An apply whose preview expired or was replaced is refused with `reason: "previewExpired"`; preview
again, and apply at once if the new preview is the same.

Each item has a stable ID **within that preview**, a name and kind (`persona`, `memory`,
`skill`, `wake`, `integration`, `channel`, `secret`, `history`, `chat`). `state` is `ready` or
`skipped`; the reason is always supplied. Ready items come over with their bot, skills with their
scripts and wake-ups included; skipped items do not. Do not send a secret's value. Display its
key name and explain that the person adds it to the vault. Channels (Telegram, Slack, etc.) are
left out for now and listed only under Details as skipped (`"Channels don’t come over yet."`).
`have` marks an item the bot brought over before has already.

The box words what a client shows, and a client counts nothing. A bot's `state` is `new`, `update`
(brought over before, with something it hasn't yet) or `upToDate`; `selected` is `true` for both
`new` and `update` bots by default and `false` for `upToDate`. A schedule difference from
an older import with no stored routine digest leaves the update unchecked, with a note
that choosing it will replace the schedule. `chips` say what
comes over, non-zero only ("12 memories", "4 skills"), and for an update only what's missing
("+2 memories", "New persona"); none when up to date. `badge` ("Already in Kuvo") and `status`
("Up to date") mark one brought over before; an item it has already says so as its reason. `note`,
for a new bot and only when needed, is the quiet line of what's left to do ("1 Vault key · 1 left out").

## Background runs and follow-ups

Bringing bots over is a run kept by the box, not one long request the client waits on:

- `POST kuvo/bot-import/apply` validates the preview token and choices, refuses with `409 Conflict`
  if another run is already running, persists the initial run to `run/bot-import/run.json` (metadata
  and key names only, never secret values or bot content), spawns a background task that brings the
  chosen bots over one by one, and answers immediately with `{run, bots}`.
- Leaving the page or closing the app does not stop the run. Reopening reads `GET kuvo/bot-import/run?open=1`:
  - While running, it returns the live run.
  - Once done and not yet seen, it returns the finished run and marks it seen.
  - Opening fresh again after it ended and was seen clears it and returns `{run: null}` so the page
    starts at Choose.
  - `POST kuvo/bot-import/run/done` clears a finished run explicitly (returns `409` while still
    running).
- `GET kuvo/bot-import/run/events` streams `{run}` snapshots as NDJSON whenever a bot finishes, fails,
  is retried, or the run completes. While at least one client holds `run/events` open, the box knows
  the user is watching. If the run finishes with no watchers (and `firstRun` was false), the box
  emits one bell notice (`category: "bot-import"`, `data.open: "bot-import"`) titled with the run's
  title ("All 5 bots are in Kuvo" or "4 of 5 bots are in Kuvo") so clicking the bell opens Bring Your
  Bots Over.
- A bot's run `state` is `waiting`, `working`, `imported`, `updated` or `failed`. Its live `needs`
  are computed from Vault right now (API keys only; channels are left out for now). Adding a
  shared Vault key immediately clears it on every bot that needed it.
- A need's `bots` are every bot on that computer still waiting for the key: this run's and those
  brought over before, as the reminders name them. A key is added with `POST kuvo/vault/items`. On
  a computer with `vault.run` the app sends `who: [{bot}, …]`, the ids of exactly those bots, so
  they may use it on their own (bots without an id leave it to the Vault's default, and the sheet
  says "Your bots"). A main computer older than `vault.run` refuses `who` until it updates; the app
  then adds the key without it, as before. A computer without `vault.run` can't give its bots a key
  at all, so the app offers no Add there: each needed key says that Kuvo on that computer needs to
  update first.
- If a bot fails, no other bot is affected. `POST kuvo/bot-import/run/retry` re-reads that bot from
  its source folder on disk and retries only that bot without touching or doubling the others.
- If the box restarts mid-run, startup recovery checks each `working` bot against existing linked
  bots (`find()`): a bot that already finished stays finished (never doubled), any half-made
  `.making` folder is cleaned up by `Bots`, and remaining unfinished bots are marked `failed` with a
  plain restart reason so they can be retried individually.
- Each bot that came over keeps its needed API key names in its folder.
  `GET kuvo/bot-import/reminders` returns only currently unfulfilled key items per bot (checked live
  against Vault, with `label` and `bots` sharing each key including their `id`) so the bot's chat
  can show one quiet line above its composer until everything is done or dismissed.

## Format and mapping

| Source | Recognized structure |
|---|---|
| Hermes Agent | `~/.hermes`, its root and `profiles/<name>`: SOUL.md, memories/MEMORY.md and USER.md, daily markdown, skills, config.yaml, mcp.json, cron/jobs.json. |
| OpenClaw | `~/.openclaw/openclaw.json`, agents.list and their contained workspace (default workspace or workspace-ID), SOUL/AGENTS/IDENTITY, MEMORY/USER/daily markdown, skills, cron/jobs.json; channels and MCP config. |
| OpenMausBot | `~/.openmausbot/bots.json`, config.json, routines.json; workspaces/<id>/MEMORY.md and memory/*.md, skills (including current revisions selected by skill-state/<id>/skills.json). Persona includes the persisted soul, title and description. |
| OpenBot Transfer | `openbot-transfer.json`, format `openbot-instance-transfer`, version 1: agent details, memories, routines, skills in agents/<key>/skills, settings.mcpServers, channels. |
| OpenBot folder | Platform application data folder with openbot.db. Read the agent, memory and routine projections (SQLite read-only, immutable; refuse a nonempty WAL). Read skills in the selected folder or the normal OpenBot workspace root on the computer; Transfer is the recommended way to carry custom external workspaces. |
| Grok Bot | The version-one Kuvo export described in [kuvo-export](../../catalog/skills/kuvo-export/SKILL.md). The manifest and skill folders use the same relative layout as above; `sourceId` and agent keys must be stable across exports. |

The fixtures are invented, not copied from anyone's real account.

Persona becomes the bot's job and instructions. Imported memory lives in `memory/kuvo-import.md`.
The main notes link to it and drop the starter paragraph’s “Nothing yet.” Unnamed memories
share a list under “Brought over from Grok Bot” or “Brought over from OpenBot”. The first
heading gives the file its title on the bot’s page. Each memory starts a bullet and its
continuation lines are indented, including its own Markdown. Named files keep their headings.

Preview compares whole entries, including the `## Memory` sections written by betas 105
and 106. An update reads the file again under the bot’s edit lock and adds only missing
entries. Older sections and personal notes stay as written, even when the export leaves
them out. Unchanged notes stay in place. If the notes change during staging, the update stops.

Skill packages go through the regular skill package writer
into the bot's own skills (`skills.md`, "A bot's own skills"); its job doesn't mention them.

Wake-ups use the importing computer's clock. The export skill's manifest gives a working
example of each schedule. Only active, repeating prompts come over, up to 50 wake-ups per
bot. The reader takes `prompt`, `instruction` or `payload.message` in that order. It skips
paused or disabled routines, scripts, checks, system events, non-agent tasks and schedules
with `window` or `endsAt`. Start fields are ignored. The exporter must omit routines that
would lose a constraint.

- An interval of 5–525,600 whole minutes starts afresh at import. Use `amount` with
  `unit` of `minutes`, `hours` or `days`. The reader also accepts `minutes`, `intervalMinutes`,
  `everyMinutes` or `everyMs` divisible by 60,000. Multiples of 24 hours keep the local
  clock time of the first wake-up on subsequent days.
- Calendar schedules use `kind` (or `type`) and `time` in `HH:MM` or `HHMM`.
  `daily` takes all days by default. An optional `weekdays` array can be empty, all
  seven days, Monday to Friday or a single day. `weekdays` as the kind means Monday to
  Friday. `weekly` requires one `weekday` from 0 (Sunday) to 6 (Saturday).
- Five-field cron can be the schedule string or its `expr`, `expression` or `cron` field.
  `*/N * * * *` takes divisors of 60 from 5 through 60. `0 */N * * *` takes divisors of
  24 below 24. Both start on a local clock boundary and then repeat by elapsed time.
  Fixed times take a numeric minute and hour, two stars and a day of `*`, `1-5`,
  `MON-FRI`, `mon-fri` or 0–7 (0 and 7 are Sunday). A numeric hour with minute 0
  gives a fixed time, including `0 9 * * *` for 09:00 daily.

The schedule or routine can name a time zone. With no name, the bot's clock applies.
For different zones the reader converts a fixed difference, moving the day for a weekly
repeat when necessary. The preview explains which routines stay behind if the zone is
unknown, the offset can change, the weekday set would shift or a cron step would move off
its boundary. Elapsed minute and hour intervals need no conversion.

MCP integrations go into the computer's regular settings with `disabled: true`; credential
values, headers, URL paths/query/credentials and free-form command arguments do not come over.
Re-enter the address and arguments and add the named keys before turning them on. No provider
sign-ins, old model choices, permissions, avatars or team membership come over. Chat history
stays behind, except an OpenBot transfer's chats: each comes over as a conversation of the bot,
continuable as any other (at most 500 chats of 5,000 messages; a chat whose text may hold a secret
stays behind). Their layout (`agents/<key>.history`) is read leniently: it is not checked against an upstream export.
Bots use Kuvo's normal starting model and default approvals. Preview never connects an MCP server
or runs a skill or routine.

Only allowed files are read, with finite counts and sizes. ZIP entries are never extracted;
unsafe paths, symlinks and repeated names are refused. Auth and environment files are inspected
only to identify names and exclude known values. The reader checks text against sensitive
values across the source. Only the bot's own key names and shared names reach its reminders.
No automatic filter can recognize an arbitrary secret hidden in natural language; the export skill
requires review of the text before exporting, and users must remove incidental secrets.

A link in the bot folder records its hashed source identity, imported skill names, wake identifiers
and integration names with the digest of their original sanitized configuration. Re-import uses
source path plus profile/bot ID for folders, stable agent ID for OpenBot, and stable sourceId plus
bot ID for Grok. ZIP filenames do not matter. New bots use the normal creation transaction, with a
sanitized receipt for abandoned integration writes. An update stages replacements for imported
items, preserving unrelated memory, wake-ups and skills and any integration the person has
configured since import, and restores those files and integration settings if a step fails. Chats
are brought once each (the link keeps their IDs); a bot that came over without some of its chats
(the coding agents away) says so as its `reason`, and an update brings them. The link keeps the
persona's digest too: a persona the person changed in Kuvo, still the same at the source, isn't
new, and an update leaves it as they have it. Consent is per preview; nothing from a new export
runs without new consent.

The link also records digests of each routine and the wake-up it produced. A changed
schedule replaces the same wake-up. Its next due date can advance without making the import
look new. An unchanged or locally edited wake-up stays in place, even when another part of
the bot is updated. A conflict appears as skipped in the preview. The update checks for edits
again while holding the wake-up writer's lock.
