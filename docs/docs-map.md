# Updating the guide

Edit the website only when the task includes it. Otherwise report which pages a change
affects. Check the actual controls, first launch and platform differences before naming a path.

## Which pages to check

The files are in `src/content/docs/` in **kuvo-web** and [box/help/docs](../box/help/docs/)
in this repository.

| When you change | Check |
| --- | --- |
| Installation, onboarding, platform requirements, uninstall | `get-started.md`, `index.md`, `troubleshooting.md`, [README](../README.md) |
| Adding, moving, renting or updating computers | `computers.md`, `get-started.md`, `sessions.md`, `bots.md` |
| Agent accounts, models, approvals, limits | `agents.md`, `settings.md`, `troubleshooting.md` |
| Projects, chat, files, browser, terminals, changes, Library | `sessions.md` |
| Bots, group chats, memory, schedules, imports | `bots.md` |
| Tasks and handovers | `work-queue.md` |
| Marketplace, skills, MCP or sign-ins | `integrations.md`, `agents.md`, `vault.md` |
| Settings, menu bar, tray, shortcuts | `settings.md` and the page for the action |
| Storage, network, permissions, analytics | `privacy.md`, `vault.md`, [footprint](footprint.md), [telemetry](telemetry.md) |

Check the home page (`src/pages/index.astro`), download pages and screenshots if a claim,
button or image changes. Use the [shots binary](../gpui/README.md) and a private demo home.
Release and availability settings live in `src/lib/site.ts`, `launch.ts` and `downloads.ts`.

## Keep help and the site together

1. In the website repo, change the Markdown and its `updated:` date. Keep the front matter.
   Use headings people search for. Write paths like **Settings › Accounts**.
   Add new page IDs to `src/lib/docs-nav.ts`. Check `src/pages/llms.txt.ts` for summaries.
   The build assembles `/llms-full.txt` from the guide.
2. In a clean website checkout run `npm ci`, `npm run build`, `npm run check` and
   `node deploy/test-redirects.mjs`. Commit the website changes locally.
3. Copy the entire Markdown set from that commit to `box/help/docs/`. Check for retired
   pages too. Set `box/help/docs-revision` to the website commit's full hash.
4. Run the [help checks](../box/help/README.md#checks). Stage the guide and pin together.
   Compare `git write-tree --prefix=box/help/docs/` here with
   `git rev-parse HEAD:src/content/docs` in the website checkout. They must match.
   Commit locally and report both hashes.

A release embeds its own copy. Never fetch the site during a build or a help request.
