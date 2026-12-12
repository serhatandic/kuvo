# Kuvo Marketplace catalog

This directory is the single source for Marketplace integrations, ready-made bots
and skills. New Bot and Marketplace use the same bot list.

- `apps/<id>/app.json` describes a remote MCP server and records the source of
  `logo.png`. Each logo belongs to its publisher and identifies the integration.
- `agents/<id>/agent.json` describes a ready-made bot, its job, dependencies,
  suggested model and routines. The list can be empty.
- `skills/<id>/skill.json` describes a skill. The builder packages its `SKILL.md`.

[build.ts](build.ts) combines these entries into [index.json](index.json).
Kuvo embeds that snapshot in each release. The same file can be published
separately at `https://api.kuvo.run/v1/marketplace` for updates between releases.
Kuvo uses a downloaded snapshot only when its `revision` is higher than the
bundled revision. A refresh must also be newer than the copy already saved.

See [Contributing to the catalog](CONTRIBUTING.md) to suggest an entry or
prepare and check a new revision.
