# Kuvo

Kuvo runs coding agents, with any model, on all of a user's computers. Every computer runs a box (`box/`, Rust): it runs the agents installed there, keeps their conversations and talks to the user's other computers. The desktop app (`gpui/`, Rust on GPUI) is a thin client of every box. macOS, Linux and Windows. Swift is only in Kuvo Helper (`mac/helper/`).

`AGENTS.md` and `GEMINI.md` link here. Rules marked (strict) never bend.

## Rules

**Where code goes**
- **A box decides, a client draws (strict).** All logic that isn't drawing goes in `box/`, never in a client. Logic already in a client: don't extend it; move it or list it. If something can't be on the box, ask first.
- **Equal computers, one setup (strict).** Each box works with no client and talks to the others through the relay. One is the main computer, which decides what they share; another takes over when it's away. Lists merge across computers, rows name their computer, "Runs on" picks where work starts.
- **Send and save only what changed (strict).** One change never sends or rewrites a whole item, list or file. It goes only to a computer that needs it, and nothing goes when nothing changed. Whatever is kept has a limit or an end. A new or changed message between computers comes with its bytes, counted with thousands of rows and a long history, and a test that holds them (`relay-traffic.md`).
- **Versions mix.** A newer box works with released ones. Each computer updates itself: never locked, nothing manual.
- **Idiomatic Rust:** real types, `Result` errors, ownership for resources, tasks and channels, one seam per platform.
- **Footprint contained (strict).** Kuvo writes only in its own folders (`~/.kuvo-code`), gone when they're deleted. Tests and demos use homes of their own. Keep developer builds and staging in `~/.kuvo-code-build/`. Clear inherited Kuvo paths too. A temporary HOME alone can still point tests at real data.
- **Built files are never hand-edited (strict):** `answers.json`, `features.json`; run `scripts/build-built.sh`. Keep generated bundles, route tables and vectors out of Git. A feature name is one line, in order, in `FEATURES`.

**What people see**
- **UI drafts first (strict).** Before a new screen, control or visible change, draft two or three options (light and dark) with a recommendation; the user picks. Match the app's existing look and cover every state.
- **One design system (strict).** Screens are built only from kuvo_ui's pieces and its theme's colours, sizes and spacing (`docs/ui-pieces.md`). If no piece fits, add or extend one in kuvo_ui and show it in the gallery first.
- **Never show what isn't known as if it were (strict).** Late, old or missing data is never drawn as a finished view: no "0", empty list, "not added" or Connect for something the person may already have. Show what's certain, say what's loading or couldn't be checked and why, and offer an action only once its state is confirmed. A fix covers every such moment (just started, just woken, offline, another computer late), not only the one reported.
- **Plain words.** Users read computer names, never "box".
- **Brand:** ask before icons, logos, colours or taglines.

**What agents are told**
- **Kuvo tells agents about Kuvo and their role (strict):** what it is, what its tools do, and how to use what it gives them. Never extra process on top, like telling every session to review its work: that's the user's to ask for.

**Working**
- **Tests (strict):** deterministic scenarios through real components. A bug fix starts with a test that fails on the old code. Across computers, test with two real boxes. Run only the tests for what you changed. One AI review only where a mistake could lose someone's data or break updates.
- **Rare cases wait (strict).** One quick try, then file it in the Work Queue (label Edge cases), name it in your report and go on. Only lost data, a dead app or a failure your change causes is worth stopping for.
- **Never kill by pattern (strict).** No `pkill`, `killall` or `pgrep … | kill`; only what you started, by PID.
- **Never push, tag, deploy or open a PR (strict),** and no GitHub polling. Commit tested work to your branch; the lead merges and pushes.
- **Commits:** small, plain messages; no Co-Authored-By or AI lines; no personal paths or secrets. The repo is public: working notes, drafts and shots stay in `.claude/`, never force-added.
- Use `scripts/cargo-box.sh` from the root and `../scripts/cargo-locked.sh` from `gpui/`. They take their own slots. Other heavy commands go through `scripts/heavy.sh`. Run once and wait, without polling. `KUVO_HEAVY_PRIORITY=high` is only for release builds.
- **Every change:** a line under Unreleased in `docs/every-change.md` for anything people would notice. `CHANGELOG.md` is the short text the app and the release show, written at a release (`docs/releases.md`).
- Edit the website only in tasks about it. When its docs change, pin the same text in `box/help/` (see `docs/docs-map.md`). Outside contributions: issues only, never PRs.

## Where to read more

Before you start: `docs/architecture/how-kuvo-works.md` (the boxes, and where new code goes), `docs/working-here.md` (reporting, designing UI), `docs/testing.md` before writing a test, `CONTRIBUTING.md` (setup and builds).

Before changing one of these, read its page in `docs/architecture/`:
- **Stored files and messages:** `stored-formats.md` (every format's version rule; a test reads it), `kept-files.md` (how each file grows and what ends it, from `kuvo_store/src/declarations/kept/places.rs`: a test build refuses a file or a table that isn't there). Routes: their definition in `box/crates/kuvo_protocol/schema`, and `protocol/PROTOCOL.md`.
- **Box and relay:** `rust-box.md`, `message-delivery.md`, `one-client-process.md`, `small-computer.md`, `relay-traffic.md`
- **Computers and updates:** `updates-unstoppable.md`, `membership-lifecycle.md`, `verified-removal-and-recovery.md`, `windows-app.md`, `linux-app.md`, `mac-permissions.md`
- **Agents and bots:** `agent-accounts.md`, `opencode-agent.md`, `usage-readings.md`, `bot-memory.md`, `bot-import.md`, `bots-by-agents.md`, `skills.md`, `session-prs.md`, `project-starts.md`, `undo-snapshots.md`
- **Security and Vault:** `security.md`, `vault-08.md`
- **Services:** `integrations-relay.md`, `marketplace-sign-in.md`, `sandboxes-boat.md`, `account-plans.md`, `telemetry.md`; the account service: `account/README.md`

In `docs/`: `your-settings-pages.md`, `footprint.md`, `telemetry.md` (what Kuvo sends), `releases.md`, `upstreams.md`, `docs-map.md` (which website page a change touches).
