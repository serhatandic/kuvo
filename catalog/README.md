# Kuvo Marketplace catalog

This directory is the single source for Marketplace integrations, ready-made bots
and skills. New Bot and Marketplace use the same bot list.

- `apps/<id>/app.json` describes a remote MCP server and records the source of
  `logo.png`. Each logo belongs to its publisher and identifies the integration.
- `agents/<id>/agent.json` describes a ready-made bot, its job, dependencies,
  suggested model and routines. The list can be empty.
- `skills/<id>/skill.json` describes a skill. The builder packages its `SKILL.md`.

[build.ts](build.ts) combines these entries into [index.json](index.json).
This directory is the source; the published file is not served from GitHub or
the website. Every Kuvo reads the Marketplace list from
`https://api.kuvo.run/v1/marketplace/signed`, checking once a day and whenever
Marketplace opens, so new entries appear without a Kuvo update. The snapshot
built into each release is only a fallback used when the server cannot be
reached. A downloaded list is used only when it's signed with the Marketplace key
and its `revision` is higher than the built-in one and the saved copy; a broken,
unsigned or older answer changes nothing. An add names the entry as it was shown,
so one that changed meanwhile is looked at again first.

See [Contributing to the catalog](CONTRIBUTING.md) to suggest an entry or
prepare, check and publish a new revision.
