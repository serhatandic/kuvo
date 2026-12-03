---
name: kuvo-export
description: Prepare a user-approved export of Grok Bot's persona, memories, skills and repeating routines for Kuvo. Never include secrets or conversations.
---

# Export my bots to Kuvo

Use this only when the person explicitly asks to export their bots. Ask which bots to include.
Show the person the list of things you can carry, then let them approve the list before creating the file.

Create a ZIP named `kuvo-bots-YYYY-MM-DD.zip` in the person's Downloads (or offer it as a downloadable file
if you are in a hosted environment). The ZIP has one root manifest named `kuvo-import.json`:

```json
{
  "format": "kuvo-bot-import",
  "version": 1,
  "sourceId": "a-stable-non-secret-export-id",
  "agents": [
    {
      "key": "a-stable-non-secret-bot-id",
      "name": "Gardener",
      "title": "Keep garden notes organized",
      "instructions": "The person's approved instructions",
      "memories": ["An approved lasting preference"],
      "routines": [
        {
          "name": "Garden round",
          "instruction": "Review garden notes",
          "active": true,
          "schedule": { "kind": "interval", "amount": 1, "unit": "hours" }
        }
      ],
      "mcpServers": [],
      "channels": [{ "name": "Telegram" }],
      "secretNames": ["GARDEN_TOKEN"]
    }
  ]
}
```

Keep `sourceId` and each `key` the same on later exports. They can contain only letters, digits,
hyphens and underscores. They identify the source; they must never be credentials, email addresses
or account tokens. If the service does not offer a stable public bot ID, let the person choose one and
make a note of it for their next export.

- Copy only the persona and lasting memories the person approved, not a conversation transcript.
  Use no more than 50 short memories per bot. Remove private access information from all text.
- Skills go in `agents/<key>/skills/<skill-name>/SKILL.md`. Include only files that the person
  explicitly approves; files other than SKILL.md need a separate confirmation on import.
  Use regular files, not links. Never include credentials, dotfiles, caches or chat logs.
- List repeating routines with their actual prompts and supported interval in minutes, hours or
  days (at least five minutes). Do not enable an inactive routine. Kuvo asks before starting any
  imported wake-up. Do not translate an unsupported schedule into an approximate one.
- For MCP servers include only name and non-secret command executable or public HTTPS origin.
  Do not include arguments, environment or header values, authorization information, private paths
  or URL parameters. Kuvo imports these servers turned off; the person sets them up again.
- List messaging channel names only, never their connection data.
- List secret **names** in `secretNames` so the person can add them to Kuvo's vault. Never inspect
  secrets for export; never put keys, passwords, access tokens, sign-ins or credential files in the ZIP.
  If unsure whether a piece of text is a credential, leave that item out.

Show the person what's in the ZIP and what you left out. They can choose it in Kuvo's Import screen.
Do not send it to another person or service.
