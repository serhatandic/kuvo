# Upstreams

Kuvo is built on other projects, and keeps up with them. **Kuvo Watchman checks every upstream below each Monday at 10:00** and tells the user what it found. Other sessions don't check them at their start: they update one only when their task needs it. Either way, this is how to check and update each.

Versions aren't repeated here: the file named beside each upstream holds its pin.

## Coding agents

Most agents are the computer's own programs, which Kuvo installs and updates with their makers' tools. There is no pin to move: read what changed in each release, and check that Kuvo's adapter in `box/crates/kuvo_agents/src` still fits. The install commands are in `account_rows.rs`, the updating in `program_updates.rs`.

| Agent | Released as | Adapter | Pinned |
|---|---|---|---|
| Claude Code | npm `@anthropic-ai/claude-code` | `claude.rs` | No |
| Codex | npm `@openai/codex` | `codex.rs` | No |
| OpenCode | npm `@opencode/cli` (`opencode-ai` is its earlier name) | `opencode.rs` | Only the oldest version Kuvo accepts: `MINIMUM` in `program_updates/opencode.rs` |
| Antigravity (`agy`) | Google's installer and feed ([agent accounts](architecture/agent-accounts.md#updates-and-notices)) | `acp/antigravity.rs` | No |
| Grok Build (`cursor`) | npm `@cursor/sdk`, run by a Bun of its own | `cursor.rs` | The SDK: `CURSOR_SDK` in `cursor/worker.rs`. Bun: `BUN_VERSION` and each system's SHA-256 in `cursor/bun.rs` |

- **Moving Cursor's SDK:** change `CURSOR_SDK_VERSION` in `protocol/conformance/cursor.mjs` with it, and read the note on `PREVIOUS_CURSOR_SDK` first: conversations still running on the version before need it.
- **`box/resources/shared/engine-pin.json`** is the OpenCode build that releases name for older boxes. It isn't the OpenCode conversations run on, so a new OpenCode release is no reason to move it ([why](architecture/opencode-agent.md)).
- **`box/resources/catalogs/opencode-providers.json`** is who can be signed in to through OpenCode, for a computer that hasn't installed it yet: the first minutes offer them, then OpenCode's own list counts. Write it anew from the current OpenCode now and then: `node scripts/refresh-opencode-providers.mjs ~/.opencode/bin/opencode`.
- **OpenCode's free models** come and go, and what each does with what it's sent changes too. `LEARN_NOTHING` in `box/crates/kuvo_work/src/bots/free_model.rs` names those that learn nothing from it, best first, which Chief may start on by himself: check it against [OpenCode's own list](https://opencode.ai/docs/zen) before each release.

## Integrations' servers

`box/resources/catalogs/integrations.json` and `integrations-mac.json` (the Mac's) name each integration's server: official URLs, and npm packages pinned to a version (`mcp-server-apple-events`, on the Mac only, `@softeria/ms-365-mcp-server`, `caldav-mcp` and `@todoist/mcp`). `mcp-catalog.json` beside them pins `chrome-devtools-mcp`. A box's release carries all three (`scripts/rust-box-files.mjs`).

Check the packages on npm (`https://registry.npmjs.org/<package>/latest`) and move the pins in every file that has them, reading their changes for new keys or settings. Check that the official URLs still answer, and whether a service now has its maker's own server (move it off the browser or an open-source package when it does).

The Marketplace's remote servers are in `catalog/apps`; `catalog/CONTRIBUTING.md` says how to change them and sign and publish the list served at `https://api.kuvo.run/v1/marketplace/signed`.

## The browser

Chrome for Testing is pinned for each system, with its SHA-256: `box/resources/browser/mac.json`, `box/resources/browser/linux.json` (with the Rocky Linux libraries and fonts it needs) and `box/crates/kuvo_services/src/browser/install/windows.json`. Each computer moves to newer Stable builds by itself; the pin is the minimum, the first install and the fallback ([how](architecture/how-kuvo-works.md#chrome-stable-updates)).

`scripts/browser-runtime.py` writes the Mac and Linux files. It doesn't write Windows's: change that one by hand, to the same version.

## Model prices

Kuvo prices usage from three lists: LiteLLM's, models.dev's and OpenUsage's supplement. Their addresses are in `box/crates/kuvo_services/src/usage/price_feed.rs`. Computers fetch them while they run; the copies in `box/resources/usage/pricing` (`pricing_litellm_snapshot.json`, `pricing_models_dev_snapshot.json`, `pricing_supplement.json`) are what a release starts with, and Kuvo Account's server reads them too (`account/Dockerfile`).

Check that the three addresses still answer in the shape `price_feed.rs` reads, and that new models have a price. The LiteLLM and models.dev copies are compacted, not the files as published, and no script in the repo refreshes them.

## Code and pictures copied from other projects

- **browser-use**'s page reader, `box/resources/browser/buildDomTree.js` (its version is in `scripts/third-party-licenses.sh`), gives the browser's tools their numbered interactive elements. Keep the tool's page-reading contract when porting upstream fixes.
- **OpenUsage**: the services' marks in `gpui/assets/marks`, and the usage readers adapted in `box/crates/kuvo_services/src/usage`.
- **models.dev**: the providers' marks in `gpui/assets/marks/providers`. `gpui/LICENSES-DEPS.md` has the details of both sets of marks.
- **Lucide**: the icons in `gpui/assets/icons`. `MAPPING.md` there has the version and each icon's source, and `tools/convert.py` writes them.

## Building and packaging

- **Rust**: `gpui/rust-toolchain.toml` and `box/rust-toolchain.toml`. Move both together, to the version the pinned GPUI is built with.
- **GPUI**: the `gpui` and `gpui_platform` crates, both at one Git revision in `gpui/Cargo.toml`. Move them together. Only these Apache-2.0 crates and the Apache-2.0 ones they bring from that repository are used, never its GPL code.
- **oo7** (the keyring on Linux): a revision in `gpui/kuvo/Cargo.toml`.
- **Other Rust crates**: `gpui/Cargo.lock` and `box/Cargo.lock`, two separate workspaces.
- **Zig and llvm-mingw**, which build the box for Linux and Windows: versions and SHA-256 in `scripts/rust-release.sh`.
- **Sparkle**, the Mac app's updater: version and SHA-256 in `scripts/sparkle.sh`. Test updates through the local desktop update rehearsal (`scripts/try-desktop-update.sh`).
- **dmgbuild**: `scripts/build-dmg.sh`.
- **Bun and Node for the Windows checks**: `scripts/windows-checks/pins.json`. This Bun is apart from Cursor's.
- **The relay and Kuvo Account**: Node's image in `relay/Dockerfile` and `account/Dockerfile`, npm packages in each one's `package-lock.json`.
- **kuvo-web**'s npm packages (`npm outdated` there), when you work on the site. Pushing kuvo-web deploys kuvo.run, so push only when the user says so.

## Retired

**Mermaid** is no longer used: neither `box/` nor `gpui/` depends on it, and agents aren't told to draw with it. Don't check it.

## Every update

Its own commit, never mixed into the user's task. Build, and run the affected tests. `scripts/third-party-licenses.sh` writes `THIRD_PARTY_LICENSES.txt`: change the versions typed in it where they moved, run it and commit both. For a Rust crate, update `gpui/LICENSES-DEPS.md` too. Update any doc page or README that names the version, and add a `CHANGELOG.md` line when people would notice. If you can't check for updates (no network), say so instead of skipping silently.
