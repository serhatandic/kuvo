---
name: kuvo-export
description: Prepare an approved ZIP of Grok Bot instructions, memories, skills and schedules for Kuvo. Never include secrets or conversations.
---

# Export my bots to Kuvo

Only export when the person asks. Ask which bots to include. Show the list of items, including
each prompt, schedule and supporting skill file. **Get approval before creating the ZIP.**
Importing a bot enables its wake-ups and includes its skill files, even scripts, without
another prompt for each one.

Never inspect credentials for export. Leave out conversations, sign-ins, key values, passwords,
tokens, credential files and private paths. Check every field and file, including prompts.
If an item might contain a secret, omit it.

## Write the ZIP

Save `kuvo-bots-YYYY-MM-DD.zip` in Downloads or offer it as a download. Put `kuvo-import.json`
at the root. Use this example as a guide. Replace the sample data with the approved items only.
Use empty arrays where appropriate.

```json
{
  "format": "kuvo-bot-import",
  "version": 1,
  "sourceId": "garden-source",
  "agents": [
    {
      "key": "gardener",
      "name": "Gardener",
      "title": "Keep garden notes organized",
      "description": "Track seeds and planting dates",
      "instructions": "Group notes by plant.",
      "memories": ["The person prefers metric units."],
      "routines": [
        {"name":"Minutes", "instruction":"Review sensor notes.", "active":true, "schedule":{"kind":"interval","amount":15,"unit":"minutes"}},
        {"name":"Hours", "instruction":"Check greenhouse notes.", "active":true, "schedule":{"kind":"interval","amount":2,"unit":"hours"}},
        {"name":"Days", "instruction":"Review seedlings.", "active":true, "schedule":{"kind":"interval","amount":3,"unit":"days"}},
        {"name":"Daily", "instruction":"List today's tasks.", "active":true, "schedule":{"kind":"daily","time":"07:00"}},
        {"name":"Weekdays", "instruction":"Plan the garden round.", "active":true, "schedule":{"kind":"weekdays","time":"09:00"}},
        {"name":"Weekly", "instruction":"Review the week so far.", "active":true, "schedule":{"kind":"weekly","weekday":3,"time":"16:05"}},
        {"name":"Cron minutes", "instruction":"Check frost notes.", "active":true, "schedule":"*/20 * * * *"},
        {"name":"Cron hours", "instruction":"Review soil readings.", "active":true, "schedule":"0 */6 * * *"},
        {"name":"Cron daily", "instruction":"Review watering.", "active":true, "schedule":"25 10 * * *"},
        {"name":"Cron weekdays", "instruction":"Check deliveries.", "active":true, "schedule":"0 8 * * 1-5"},
        {"name":"Cron weekly", "instruction":"List seeds to buy.", "active":true, "schedule":"45 14 * * 7"}
      ],
      "mcpServers": [
        {"name":"Notes", "command":"notes-mcp"},
        {"name":"Plants", "url":"https://plants.example.org"}
      ],
      "channels": [{"name":"Telegram"}],
      "secretNames": ["GARDEN_TOKEN"]
    }
  ]
}
```

## Choose an exact schedule

Export only active routines with a nonempty prompt. Copy the prompt into `instruction`.
Omit paused or disabled routines and those that run scripts, perform checks as triggers,
send system events, run only once, have a time window or end date, or require anything
beyond the schedule. Never drop a condition or approximate a schedule. Each bot can have
50 wake-ups in total. If a limit would be exceeded, let the person choose what to keep.

Give times in the person's own time zone. Kuvo uses the importing computer's clock and ignores
time zone fields. Check with the person if the zones differ or are unclear. When converting,
adjust the day as well and tell them the original and converted times and zones. If the match
would break when clocks change, leave that routine out and explain why.

- **Intervals** use a whole number of minutes, hours or days, from 5 minutes through 365 days.
  They restart at import. Whole days keep the clock time of the first wake-up. Use an interval
  only when the start time is flexible. Convert milliseconds only if they give whole minutes.
- **Clock times** use 24-hour `HH:MM`. Choose `daily` for every day, `weekdays` for Monday
  through Friday, or `weekly` with one `weekday` (0 Sunday through 6 Saturday). Use these
  for the equivalent day lists (all seven days, 1–5 or one day). Omit other combinations.
- **Cron** can be a five-field string like the last five examples. For `*/N * * * *`, N is
  5, 6, 10, 12, 15, 20, 30 or 60. For `0 */N * * *`, N is 1, 2, 3, 4, 6, 8 or 12.
  These start on a clock boundary and repeat at that interval. For `minute hour * * day`,
  use minute 0–59 and hour 0–23. The day can be `*`, `1-5` (`MON-FRI` or `mon-fri`), or
  one number 0–7 (both 0 and 7 mean Sunday). For a daily time on the hour such as
  `0 7 * * *`, use the `daily` example above. Kuvo skips that cron string.

## Other fields and files

- Reuse the same non-secret `sourceId` and each bot's unique `key` on later exports.
  Use 1–128 ASCII letters, digits, hyphens or underscores for IDs and secret names. If there
  is no stable public ID, have the person choose one and keep it. Never use email addresses
  or credentials as IDs.
- Keep the approved persona in `title`, `description` and `instructions`. Put each approved
  lasting memory in its own string. There is no separate count limit on memories.
- Put skills in `agents/<key>/skills/<skill-name>/SKILL.md` with their approved supporting
  files alongside. Use regular UTF-8 text files only, up to 128 files and 2 MiB per skill
  including at most 1 MiB for `SKILL.md`. Omit links, hidden files, caches and logs.
- For each MCP server give its name and either a single executable name without spaces or
  a public HTTPS origin. Omit arguments, environment, headers, URL paths and parameters.
  Servers arrive turned off. The person finishes setup in Kuvo.
- List channel names only, never connection data. Kuvo shows them as skipped. List needed key names
  in `secretNames` so the person can add them to Kuvo's Vault. If bots need different keys,
  put them in separate ZIPs with the same `sourceId` so their key reminders stay separate.
- Use at most 100 bots and 10,000 entries per ZIP. Stay under 64 MiB uncompressed and
  2 MiB for the manifest. Use unique paths even when ignoring case.

Show the person what the ZIP contains. List every omission and why, including schedules
you couldn't keep exactly. They can choose the ZIP in Kuvo under Bring Your Bots Over.
Never send it to another person or service.
