# Kuvo

Kuvo runs coding agents, with any model, on all of a user's computers. Every computer runs a box (`box/`, Rust): it runs the coding agents installed there, keeps their conversations and talks to the user's other computers. The desktop app (`gpui/`, Rust on GPUI) is a thin client of every box. macOS, Linux and Windows. Swift is only in Kuvo Helper (`mac/helper/`).

Every session reads this file first (`AGENTS.md` and `GEMINI.md` link here). Rules marked (strict) never bend; the index below has the details.

## Rules

- **A box decides, a client draws (strict).** All logic that isn't drawing goes in `box/`: never in a client, never only for this Mac. Logic already in a client: don't extend it; move it or list it. If something can't be on the box, ask first.
- **Equal computers, one setup (strict).** Each box works with no client and talks to the others through the relay. One is the main computer, which decides what they share; another takes over when it's away. Lists merge across computers, rows name their computer, "Runs on" picks where work starts.
- **Idiomatic Rust:** real types, `Result` errors, ownership for resources, tasks and channels, one seam per platform. A newer box works with released ones.
- **Plain words.** Users read computer names, never "box".
- **Updates:** each computer's own updater prepares a release and switches by itself; never locked, nothing manual; mixed versions keep working together.
- **UI drafts first (strict).** Before any new screen, control or visible change, draft two or three options (light and dark) with a recommendation; the user picks. Match the app's existing look and every state.
- **One design system (strict).** Screens in `gpui/kuvo` are built only from kuvo_ui's pieces, and every colour, size and spacing comes from its theme. Never draw your own button, row, field, popover, dialog, or loading or empty state; if no piece fits, add or extend one in kuvo_ui, show it in the gallery, then use it. Every piece, and when to use it: `docs/ui-pieces.md`.
- **Never show what isn't known as if it were (strict).** Late, old or missing data is never drawn as a finished view: no "0", no empty list, no "not added", no Connect or Add for something the person may already have. Show what's known for certain, say what's still loading or couldn't be checked and why, and offer an action only once its state is confirmed. A fix for wrong data on screen covers every such moment (just started, just woken, offline, another computer late, a list that's behind), not only the one reported.
- **Kuvo tells agents about Kuvo and their role (strict).** That's what Kuvo is, what its tools do, the agent's role (a bot leads work and hands it to sessions), and how to use what Kuvo gives it, so that it works: its memory, the Work Queue, wake-ups, reports, the user's projects. Never extra process on top, like telling every session to review its work: that's the user's to ask for.
- **Tests (strict):** scenarios through real components; a bug fix starts with a test that fails on the old code; deterministic. Run only the tests for what you changed, no full suites. One AI review only where a mistake could lose someone's data or break updates; none elsewhere.
- Commands through `scripts/heavy.sh` queue automatically. Run once and wait without polling the queue or `ps`. Only release builds may use `KUVO_HEAVY_PRIORITY=high`.
- **Rare cases wait (strict).** A rare edge case, a one-off failure or a detail people wouldn't miss never holds up the task: one quick try, then file it in the Work Queue (label Edge cases), name it in your report and go on. Only lost data, a dead app, or a failure your change causes is worth stopping for.
- **Never kill by pattern (strict).** No `pkill`, `killall` or `pgrep … | kill`; kill only what you started, by PID.
- **Footprint contained (strict).** Kuvo writes only in its own folders (`~/.kuvo-code` on a computer), gone when they're deleted; tests and demos use folders of their own.
- Keep developer-only compilers, release staging and reference copies under `~/.kuvo-code-build/`, not in the running app's temporary folder (its launchers clear old entries).
- **Built files are never hand-edited (strict):** `answers.json`, `features.json`. Generated bundles and vectors never go in git. Run `scripts/build-built.sh`. A feature name is one line, in order, in `FEATURES`.
- **Never push, tag or open a PR (strict).** Commit tested work to your branch; the lead merges and pushes on the user's word. No GitHub polling.
- **Commits:** small, plain messages; no Co-Authored-By or AI lines; no personal paths or secrets (the repo is public).
- **The repo holds what a public reader needs.** Working notes, drafts and shots stay in `.claude/`, which is ignored: never force-add it.
- **Changelog:** a line under Unreleased in `CHANGELOG.md` for anything people would notice.
- **Brand:** ask the user before icons, logos, colors or taglines.
- **The website** (`../kuvo-web`) changes only in tasks about it, and is deployed only on the user's word.
- **No outside contributions:** issues only, never PRs.

## Index

- `docs/architecture/how-kuvo-works.md`: how the boxes work (main computer, updates, ownership, agents, how clients connect) and where new code goes. Read first.
- `docs/architecture/message-delivery.md`: sending without waiting on a box.
- `docs/architecture/one-client-process.md`: one client process per computer.
- `docs/architecture/small-computer.md`: the resource budget; what starts on demand.
- `docs/architecture/agent-accounts.md`: coding-agent sign-ins and accounts.
- `docs/architecture/bot-memory.md`: a bot's one memory, how every agent gets it, and bringing Claude Code's over.
- `docs/architecture/windows-app.md`: the app installed on Windows: `KuvoSetup.exe`, its layout, switching versions, uninstalling.
- `docs/architecture/linux-app.md`: the app on Linux: the one command that installs it, a server too, its layout, how a version is switched and removed, and how a release reaches kuvo.run/install.sh.
- `docs/architecture/rust-box.md`: the box's shape and contract.
- `docs/architecture/updates-unstoppable.md`: the updater, going back, and the rescue job.
- `docs/telemetry.md`: the published list of what Kuvo sends (written from `kuvo_telemetry`); `docs/architecture/telemetry.md`, how it's sent.
- `docs/architecture/security.md`: what's public, who could attack it, what protects it, and the open gaps.
- `docs/architecture/vault-08.md`: the vault: its key, sharing between computers, what agents and the browser may get, what a route must never do.
- `docs/architecture/stored-formats.md`: every stored file and message family with its version rule; read before changing one (a test reads it).
- `docs/architecture/membership-lifecycle.md`: joining again after an unlink.
- `docs/architecture/verified-removal-and-recovery.md`: removing a computer safely, and getting its backed-up work back.
- `docs/architecture/bot-import.md`: bringing bots in from local folders or a ZIP.
- `docs/architecture/integrations-relay.md`: how a connected Marketplace app reaches conversations.
- `docs/architecture/session-prs.md`: how a session's pull request is read from GitHub.
- `docs/architecture/sandboxes-boat.md`: rented computers on boat.dev.
- `docs/working-here.md`: how sessions work (reporting, the user away, subagents, handovers), designing UI, GitHub.
- `docs/testing.md`: read before writing a test; how to run them, Linux (lokum) and Windows checks.
- `docs/your-settings-pages.md`: adding a page to the desktop app's Your settings.
- `docs/footprint.md`: what Kuvo may leave on a computer, and the exceptions.
- `docs/releases.md`: the local release path; tags and public publication only on the user's word.
- `docs/upstreams.md`: what we build on; Kuvo Watchman checks it weekly.
- `docs/docs-map.md`: which website page each change touches.
- `CONTRIBUTING.md`: setup, builds, Rust through `scripts/cargo-locked.sh` (the app) and `scripts/cargo-box.sh` (the box), route scenarios, what branches don't edit by hand, compatibility markers.
- `account/README.md`: the Kuvo Account service (Node + SQLite, on the VPS beside the relay) for hosted sandboxes and the work licence: sign-in, plans, capacity, Creem payments, waitlist, admin API, deploy and backups.
- `protocol/PROTOCOL.md`: how boxes and clients talk. Routes are documented in their definition (`box/crates/kuvo_protocol/schema`); `scripts/build-built.sh` writes `protocol/ROUTES.md` for a readable list. Add to PROTOCOL.md only a rule a client must know that the route can't say, in a few lines.
