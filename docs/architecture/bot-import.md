# Bring bots into Kuvo

A computer reads its own local folders or a ZIP the person picked. Import is an explicit choice,
not a sync; the original files are never modified. The app only draws known sources, a folder/file
picker, the preview and the apply result. The feature name is `bots.import`. Use it only on a
computer advertising that name. These are Rust-only routes; no reference TypeScript change.

## Routes

All routes require a desktop client. Send them to the computer holding the source and
creating the bots, not another computer in the setup.

| Method and path | Request | Answer (200) |
|---|---|---|
| GET `kuvo/bot-import/sources` | none | `{sources: [{source, name, path}]}` |
| POST `kuvo/bot-import/preview` | `{source, path?}` or `{sources: [{source, path?}]}` (1 to 8) | `{token, source?, sourceName?, groups: [{source, name, title, history?, problem?, bots}], bots: [bot]}` |
| POST `kuvo/bot-import/apply` | `{token, bots: [{key, decision}]}` | `{bots: [{key, name, state, botId?, reason?}]}` |
| GET `kuvo/bot-import/todo` | none | `{items: [need + {id, line, bots}], said}` |
| GET `kuvo/bot-import/reminders` | none | `{reminders: [{bot, title, items: [need]}]}` |
| POST `kuvo/bot-import/reminders/dismiss` | `{bot}` | `{ok}` |

A bot is `{key, name, existingBot?, badge?, state, status?, selected, chips, note?, items: [{id, kind, name, state,
reason, detail?, have?}]}`; a need is `{kind, name, title, action, state}`. The reminder routes are
the feature `bots.import.reminders`, Still to do is `bots.import.todo`.

Source is one of `hermes`, `open-claw`, `open-maus-bot`, `open-bot`, `grok-bot`, or `file` for a ZIP
the person picked: the box recognises a Grok Bot export or an OpenBot transfer by what it holds and
answers its `source`.
A path is an absolute path on that computer. If absent, use the detected source of that kind.
The Grok export always needs a selected ZIP. The app can obtain the bundled export skill from `GET kuvo/marketplace/skills/kuvo-export` (the `SKILL.md` entry in `files`, base64 encoded), for download or copy to Grok Bot. The sources route only checks directory existence;
call once on onboarding, not on a timer. No installation, indexing or model work starts for it.

Several sources preview together: each is a group, in the order asked, titled "OpenClaw · 3 bots"
with its history note said once ("Past chats stay in OpenClaw. Its memories keep what it learned.",
or "Past chats come over as conversations." for an OpenBot transfer holding chats). A source that
can't be read is a group with its `problem` and no bots, while the others preview; asked alone, it
refuses the preview as before. `source` and `sourceName` are said when one source was read. `bots`
is every group's bots in order, each `key` unique across the preview.

Preview is a single in-memory snapshot and has no side effects. A second preview replaces it;
the token expires after 15 minutes and is used once. Apply uses this exact snapshot, not a re-read
of changed originals. All errors before application return a plain message, normally 400 or
403. A client with an expired preview should ask for a new preview.

Each item has a stable ID **within that preview**, a name and kind (`persona`, `memory`,
`skill`, `wake`, `integration`, `channel`, `secret`, `history`, `chat`). `state` is `ready` or
`skipped`; the reason is always supplied. Ready items come over with their bot, skills with their
scripts and wake-ups included; skipped items do not. Do not send a secret's value. Display its
key name and explain that the person adds it to the vault. Connect channels again. `have` marks an
item the bot brought over before has already.

The box words what a client shows, and a client counts nothing. A bot's `state` is `new`, `update`
(brought over before, with something it hasn't yet) or `upToDate`; `selected` is whether it starts
picked (new bots). `chips` say what comes over, non-zero only ("Persona", "12 memories", "4 skills",
"2 schedules", "8 chats"), and for an update only what's missing ("+3 memories", "New persona");
none when up to date. `badge` is the pill of one brought over before ("Already in Kuvo"), `status`
what shows instead of its toggle when it's up to date ("Up to date"); an item it has already says so
as its reason. `note`, for a new bot and only when needed, is the quiet line of what's left
to do or stays out ("2 Vault keys · Telegram to reconnect · 1 left out"). A wake-up's `detail` is
its schedule and what it asks. An apply whose preview expired or was replaced is refused with
`reason: "previewExpired"`; preview again, and apply at once if the new preview is the same.

Each bot that came over (imported or updated) keeps the keys and channels it needs in its folder.
`todo` merges them across bots, each once, naming every bot (`line`, `bots`), with the row's words
(`title`, `action`) and `state` `todo` or `done`, and `said` its count ("2 left", "All done"): a key is done once a Vault item of that name is
there, a channel once a turned-on integration named for it is in the settings (letters and digits
compared, so "Garden chat" is `garden-chat`). The box works this out on each read, so a client
re-reads it while it shows unfinished rows. Once all of a bot's are done they're said once ticked,
then let go; `reminders` says the same per bot for its page until done or dismissed.

A bot with `existingBot` offers **Update it** (`update`) and **Leave it** (`leave`).
A new bot offers **Import** (`import`) and **Leave it**. Omitted bots are left alone. After apply,
each bot independently reports `imported`, `updated`, `left` or `failed`. Show the plain reason
on failure. No successful bot is undone because another fails. Apply continues even if the desktop
disconnects. A client can preview again to find out if an import completed.

## Format and mapping

| Source | Recognized structure |
|---|---|
| Hermes Agent | `~/.hermes`, its root and `profiles/<name>`: SOUL.md, memories/MEMORY.md and USER.md, daily markdown, skills, config.yaml, mcp.json, cron/jobs.json. |
| OpenClaw | `~/.openclaw/openclaw.json`, agents.list and their contained workspace (default workspace or workspace-ID), SOUL/AGENTS/IDENTITY, MEMORY/USER/daily markdown, skills, cron/jobs.json; channels and MCP config. |
| OpenMausBot | `~/.openmausbot/bots.json`, config.json, routines.json; workspaces/<id>/MEMORY.md and memory/*.md, skills (including current revisions selected by skill-state/<id>/skills.json). Persona includes the persisted soul, title and description. |
| OpenBot Transfer | `openbot-transfer.json`, format `openbot-instance-transfer`, version 1: agent details, memories, routines, skills in agents/<key>/skills, settings.mcpServers, channels. |
| OpenBot folder | Platform application data folder with openbot.db. Read the agent, memory and routine projections (SQLite read-only, immutable; refuse a nonempty WAL). Read skills in the selected folder or the normal OpenBot workspace root on the computer; Transfer is the recommended way to carry custom external workspaces. |
| Grok Bot | The version-one Kuvo export described in [kuvo-export](../../catalog/skills/kuvo-export/SKILL.md). The manifest and skill folders use the same relative layout as above; `sourceId` and agent keys must be stable across exports. |

The upstream layouts were checked against [Hermes profile distributions](https://github.com/NousResearch/hermes-agent/blob/main/website/docs/user-guide/profile-distributions.md),
[OpenClaw agent runtime](https://docs.openclaw.ai/agent),
[OpenMausBot store](https://github.com/milind-soni/OpenMausBot/blob/main/server/store.ts),
[OpenMausBot routines](https://github.com/milind-soni/OpenMausBot/blob/main/server/routines.ts) and
[OpenBot's transfer contract at ba97c38](https://github.com/nightly-labs/openbot/blob/ba97c38/src/main/instance-transfer-manifest.ts).
The fixtures are invented, not copied from anyone's real account.

Persona becomes the bot's job and instructions. Imported memory lives in `memory/kuvo-import.md`,
referenced by its normal MEMORY.md. Skill packages go through the regular skill package writer
within the bot's project (.opencode/skills). Wake-ups use the normal wake writer and the computer's clock; intervals and simple daily, weekday and weekly schedules; schedules
that Kuvo cannot represent exactly, scripts, checks, paused or special triggers stay behind.
MCP integrations go into the computer's regular settings with `disabled: true`; credential
values, headers, URL paths/query/credentials and free-form command arguments do not come over.
Re-enter the address and arguments and add the named keys before turning them on. No provider
sign-ins, old model choices, permissions, avatars or team membership come over. Chat history
stays behind, except an OpenBot transfer's chats: each comes over as a conversation of the bot,
continuable as any other (at most 500 chats of 5,000 messages; a chat whose text may hold a secret
stays behind). Their layout (`agents/<key>.history`, an index of `threads` with inline `messages`
or a contained file) is read leniently: it is not yet checked against an upstream export.
Bots use Kuvo's normal starting model and default approvals. Preview never connects an MCP server
or runs a skill or routine.

Only allowed files are read, with finite counts and sizes. ZIP entries are never extracted;
unsafe paths, symlinks and repeated names are refused. Auth and environment files are inspected
only to identify names and exclude known values. Credential-like text is skipped, not copied.
No automatic filter can recognize an arbitrary secret hidden in natural language; the export skill
requires review of the text before exporting, and users must remove incidental secrets.

A link in the bot folder records its hashed source identity, imported skill names, wake identifiers
and integration names with the digest of their original sanitized configuration. Re-import uses source path plus profile/bot ID for folders, stable agent ID
for OpenBot, and stable sourceId plus bot ID for Grok. ZIP filenames do not matter. New bots use the
normal creation transaction, with a sanitized receipt for abandoned integration writes. An update stages replacements for imported items, preserving
unrelated memory, wake-ups and skills and any integration the person has configured since import, and restores those files and integration settings if a
step fails. Chats are brought once each (the link keeps their IDs); a bot that came over without some of its
chats (the coding agents away) says so as its `reason`, and an update brings them. The link keeps
the persona's digest too: a persona the person changed in Kuvo, still the same at the source, isn't
new, and an update leaves it as they have it. Consent is per preview;
nothing from a new export runs without new consent.
