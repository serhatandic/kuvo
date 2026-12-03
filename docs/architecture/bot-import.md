# Bring bots into Kuvo

A computer reads its own local folders or a ZIP the person picked. Import is an explicit choice,
not a sync; the original files are never modified. The app only draws known sources, a folder/file
picker, the preview and the apply result. The feature name is `bots.import`. Use it only on a
computer advertising that name. These are Rust-only routes; no reference TypeScript change.

## Routes

All three routes require a desktop client. Send them to the computer holding the source and
creating the bots, not another computer in the setup.

| Method and path | Request | Answer (200) |
|---|---|---|
| GET `kuvo/bot-import/sources` | none | `{sources: [{source, name, path}]}` |
| POST `kuvo/bot-import/preview` | `{source, path?}` | `{token, source, bots: [{key, name, existingBot?, items: [{id, kind, name, state, reason}]}]}` |
| POST `kuvo/bot-import/apply` | `{token, bots: [{key, decision, allow?}]}` | `{bots: [{key, name, state, botId?, reason?}]}` |

Source is one of `hermes`, `open-claw`, `open-maus-bot`, `open-bot`, `grok-bot`.
A path is an absolute path on that computer. If absent, use the detected source of that kind.
The Grok export always needs a selected ZIP. The app can obtain the bundled export skill from `GET kuvo/marketplace/skills/kuvo-export` (the `SKILL.md` entry in `files`, base64 encoded), for download or copy to Grok Bot. The sources route only checks directory existence;
call once on onboarding, not on a timer. No installation, indexing or model work starts for it.

Preview is a single in-memory snapshot and has no side effects. A second preview replaces it;
the token expires after 15 minutes and is used once. Apply uses this exact snapshot, not a re-read
of changed originals. All errors before application return a plain message, normally 400 or
403. A client with an expired preview should ask for a new preview.

Each item has a stable ID **within that preview**, a name and kind (`persona`, `memory`,
`skill`, `wake`, `integration`, `channel`, `secret`, `history`). `state` is `ready`,
`needsOk` or `skipped`; the reason is always supplied. Do not send a secret's value. Display its
key name and explain that the person adds it to the vault. Connect channels again. History stays
behind. Items with scripts or other additional skill files, and recurring wake-ups, require their
individual approval IDs in the optional `allow` array. All other ready items come over with their
bot; skipped and unapproved items do not.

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
sign-ins, old model choices, permissions, avatars, team membership or chat history come over.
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
step fails. Consent is per preview; nothing from a new export runs without new consent.
