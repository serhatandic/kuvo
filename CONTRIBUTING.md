# Contributing to Kuvo

Kuvo does not accept outside pull requests or code contributions.
Bug reports and ideas are welcome as [GitHub issues](https://github.com/serhatandic/kuvo/issues).
Report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

This guide is for Kuvo maintainers and their coding sessions. See [CLAUDE.md](CLAUDE.md)
for session rules and [How Kuvo works](docs/architecture/how-kuvo-works.md) for the
current architecture. Keep the desktop native and put shared behavior in the box:

- **Native first.** Build the desktop UI in GPUI.
- **OpenCode stays unmodified.** It is one of the coding agents, the computer's own
  install, run through its server. Kuvo changes how working with an agent looks
  and feels. Changes to how the agent itself behaves (its tools, prompts or
  providers) belong in [opencode](https://github.com/anomalyco/opencode).
- **Few dependencies.** Lean on the system frameworks.

The desktop app lives in `gpui/`. Its box runs in `box/`, with Kuvo Helper on
macOS in `mac/helper/`.

## Maintainer development setup

Desktop development needs an Apple silicon Mac with macOS 26 or later, Xcode
27 or later, Rust, and Node for conformance. From `gpui/`, build with
`../scripts/cargo-locked.sh build -p kuvo`.

From the repository root, `scripts/build-desktop-app.sh` packages the desktop app
and `scripts/build-dmg.sh` makes the disk image. See [GPUI local runs](gpui/README.md)
and [releases](docs/releases.md).

A release carries the six built native programs and resources in `box/resources`.
`scripts/rust-release.sh <version> <bridge-folder>` stages them and the unchanged
signed transition artifact. `scripts/box-release.sh --rust-pack` packs each target
with the keeper, catalogs, and Kuvo Helper on Macs. `scripts/private-feed.sh build`
is the single release path (made locally, no CI; test releases are "beta"); it signs the manifest with the locally provisioned box
key, whose public pins live in `box/crates/kuvo_keeper/src/manifest.rs`.
See [releases](docs/releases.md).

The desktop app as a Mac bundle, for trying it on a Mac: `scripts/build-desktop-app.sh` builds
`build/Kuvo.app` (the app, `kuvo-keys`, the icon, and the box's release with Kuvo Helper in its
pack), signed ad hoc by default, and `scripts/check-desktop-app.sh` checks one (`--run`: a dry run
of a copy with another bundle ID, in a home of its own). It has a bundle ID of its own
(`run.kuvo.code.dev`, its Kuvo Helper `run.kuvo.code.dev.box`), so macOS never takes it for the Kuvo
you use, and it sets up only a folder it's given. Only a release is built as Kuvo itself. See
[release verification](docs/releases.md) for signing and publication status.

macOS starts Kuvo by itself only from `~/.kuvo-code`, so setting up another folder ends with "It's made,
and starts by itself only in ~/.kuvo-code." Start its box by hand, then open the app again:

```sh
export KUVO_DEMO_MACHINE_ROOT=.kuvo-code-dev
build/Kuvo.app/Contents/MacOS/kuvo                                              # sets it up
KUVO_HOME="$HOME/.kuvo-code-dev" "$HOME/.kuvo-code-dev/bin/kuvo-box" serve       # in another Terminal: runs until Ctrl-C
build/Kuvo.app/Contents/MacOS/kuvo
```

That's enough for setting up, the app and work on this Mac. Kuvo Helper runs only from `~/.kuvo-code`, so
there's no menu bar item, no key from the Keychain, and macOS is asked for no permission (each row says
"Kuvo Helper hasn't said yet."). Nor does such a box update itself or reach your other computers. Try those
with a signed release, on a Mac or in an account kept for it.

The keeper's plain files are in `box/resources/keeper`. Keep the compatibility
engine marker `@ENGINE@` where the packager expects it.

### Tests

Run `node --test scripts/test_product_name.mjs` after changing text the app or agents use.

Read [the testing guide](docs/testing.md) and run focused checks for the area you change and its callers:

- Desktop: `../scripts/cargo-locked.sh` from `gpui/`, with the package and test filter. Builds,
  test compilation, checks, Clippy and shots all take the one Rust slot, wherever the checkout is; use
  `scripts/heavy.sh rust <command>` for several steps in the same slot. Use the Cargo wrapper
  inside that slot too, to share compilation work without sharing runnable binaries.
- Rust box: `scripts/cargo-box.sh` runs Cargo in `box/` with its pinned toolchain and its own
  build slot. Use `scripts/cargo-box.sh build --release --locked` for a release build.
- Native conformance: generate the route table and use Node with the built box, as in the testing guide.
- Kuvo Helper: `scripts/heavy.sh mac-build swift test --package-path mac/helper`.
- Generate the route vectors with `scripts/build-built.sh`.

On macOS the two Cargo wrappers share Cargo's intermediate build directory for ordinary
`build`, `check`, `test` and `run` under
`~/.kuvo-code/build/rust` or `~/.kuvo-code/build/rust-box`, respectively. The final artifacts
stay in each checkout's `target/` (including `box/target/debug/kuvo-box`); a checkout-specific
workspace wrapper keeps its compiled-in source paths correct. Removing a checkout's target
directory after the job finishes is safe. Plain Cargo, Clippy, other Cargo subcommands, release/cross builds, target/build
directories and custom workspace wrappers set through arguments or environment stay isolated.
The shared intermediate directories are private to the lane wrappers; do not point plain Cargo at them. Set `KUVO_SHARED_CARGO=0` to opt out.
Shared development and test builds omit debug info to fit more builds in the cache. Debug
assertions and overflow checks stay on. For source locations in backtraces or a debugger,
prefix the wrapper command with `CARGO_PROFILE_DEV_DEBUG=2`, or use `CARGO_PROFILE_TEST_DEBUG=2`
for tests alone. Switching settings can recompile dependencies.

On the Mac, with Node 24 on the path, the wrappers release the Rust slot before running
selected test targets (for example `--lib`, `--test peers` or `--tests`). Cargo hands each
invocation to a runner that saves the binary and its libraries in a temporary folder. The
existing two `box` slots limit execution across both workspaces. Each run keeps Cargo's
package directory, arguments and environment. Nextest uses a temporary archive for
`nextest run` with ordinary build and test filters. Both phases have the Rust time limit.
The original command stays in the Rust slot for calls that can include doctests (including
no target selection), custom runners, cross builds, explicit output directories, Cargo
message formats and unrecognized nextest options. An enclosing `heavy.sh rust` or
`heavy.sh rust-box` command always keeps its own slot until it finishes.

Before and after a shared build its lane prunes its intermediate cache if it exceeds 16 GiB
(desktop) or 20 GiB (box), or disk space is below 20 GiB; it refuses to start if pruning cannot
restore 20 GiB of headroom. This is a cache bound between jobs, not a hard filesystem quota;
other processes and a build in progress can consume space.

If Cargo is set up to compile through sccache, these wrappers and the app's build first make sure
its shared server runs, with the system's temporary folder (`scripts/sccache-server.sh`). A server
keeps the `TMPDIR` it started with, and a session's is deleted. One already running is left alone,
and the build keeps its own `TMPDIR`.

The build scheduler gives desktop Rust (`rust`) and box Rust (`rust-box`) one slot
each, and gives `mac-build` and `box` two slots each. Waiting jobs take turns in ticket order
across checkouts, even if a busy computer delays a waiter. Dead waiters leave the queue.
`scripts/heavy.sh status` shows their holders and queues.
Set `KUVO_HEAVY_WAIT=0` to exit 75 if a job would wait. Only release builds may use
`KUVO_HEAVY_PRIORITY=high` to go first. The six release targets take three turns in pairs,
with normal priority after the first pair so waiting sessions get a turn. Jobs run at normal
process priority; `KUVO_HEAVY_LOW=1` requests lower process priority.
`KUVO_HEAVY_LIMIT` sets the command's time limit (`90m`, `600s`, `2h` or
`0` for none). Keep demo and test runs in their own app copies and box homes.

Both Cargo wrappers end a compile or lint that takes over 15 minutes of processor time or 10 GB of
memory for one crate, and name the crate (`scripts/compile-limit.sh`; `KUVO_COMPILE_MINUTES` and
`KUVO_COMPILE_GB` change that, `0` for none). Optimized builds and CI have no such limit. Where you
run Cargo without a wrapper, put the script before it: `scripts/compile-limit.sh cargo clippy`.

#### Route scenarios

The native conformance runner reads `box/test/fixtures/routes/*.json` and the
Rust-generated route table (`protocol/vectors/routes`). Add a scenario with
`name` and `steps`, setting up fixture inputs, sending a real route request and
asserting its response. Each reply is held to the schema in
`box/crates/kuvo_protocol`. Routes and their advertised features are declared
there; `scripts/route-shapes.sh` writes the table and `protocol/ROUTES.md`.
`scripts/route-vectors.sh` refreshes integration and MCP catalog fixtures.
The protocol document contains only rules that a route cannot express.

### Project layout

| Path | What's there |
| --- | --- |
| `box/` | Native Rust box, its crates, tests, and shared release resources. |
| `mac/helper/` | Kuvo Helper (Swift, macOS only): the signed program this Mac's box runs under, and `kuvo-keys`, the one-time hand-over of 0.7's Keychain items to it. Built on its own by `scripts/build-helper.sh`; its tests are `swift test` there |
| `protocol/` | How boxes and clients talk (`PROTOCOL.md`: only what a route can't say), and the vectors every side is held to (`vectors/`) |
| `gpui/` | The GPUI app, in Rust (its `README.md`) |
| `scripts/` | Builds, checks and the test runners |
| `Licenses/` | License texts for code copied into this repository |

### The box browser

Each box sets up Chrome for Testing and serves the browser panel and agent tools.
The native implementation is in `box/crates/kuvo_services/src/browser`; the
runtime pins and browser tool configuration are in `box/resources/browser`.
Browser tests use the local conformance stand-ins, never a real profile.

### Compatibility with older versions

Code that's there only for older versions or older saved data carries a marker where it is:
`COMPAT(YYYY-MM-DD): what it supports and when it can go` (`#` in a shell script). The date is
when to look at it again, not leave to drop saved data. `scripts/compat.sh` lists them all, the
oldest date first; one in `box/` or `scripts/` without a date fails
`node --test scripts/test_compat_markers.mjs`.

Older markers name a version and an item instead, `COMPAT(<version> <item>)`, with their date
after it as `[review YYYY-MM-DD]`. Their items are in PROTOCOL.md's "For released Macs" (Kuvo Code
0.5 to 0.7.2, and 0.8.0-beta.1), and `scripts/compat.sh 0.7` (or `beta.1`, `beta.30`, `layout.4`)
lists one version's. Don't add new ones.
1.0 keeps two kinds (that section, "What 1.0 keeps of this"): what keeps a box right
while an older Mac still connects, and what an earlier version left, taken in once; three more
wait for #717's next part. `protocol/compat-kinds.txt` names each item's kind; follow it in the marker's last sentence (except in files shipped byte for byte in the box release).

### The icon

`mac/AppIcon.icon` is the Icon Composer source for the desktop bundle and Kuvo
Helper. `scripts/icon.py` generates it and the README icon from artwork. It
uses numpy, OpenCV and Xcode.

### The coding agents

Claude Code, Codex, Grok Build, Antigravity and OpenCode are coding agents, each run as its
maker built it, signed in as you. The Rust box runs them in `box/crates/kuvo_agents` (OpenCode through its server, in
`src/opencode`). The box routes sessions by their agent metadata (`kuvoAgent`).

- **Claude Code**: your `claude`, over its command line (stream-json), with its sign-in.
- **Codex**: `codex app-server`, JSON-RPC over stdio.
- **Grok Build** (called Cursor until November 2026, and still `cursor` in code and saved files): Cursor's SDK (`@cursor/sdk`), in a small pinned Bun sidecar; its sign-in and agents in `agents/cursor`.
- **Antigravity**: the Agent Client Protocol (`kuvo_agents/src/acp`).
- **OpenCode**: the computer's own install, run through its server.

Cursor's SDK is installed from npm the first time it is needed (`runtime/<agent>`), at the
version in the agents' files. When changing `sdk!` in `cursor/worker.rs`, use the pinned Bun
in an empty directory with a private package named `kuvo-agents-runtime` and that exact
`@cursor/sdk` dependency. Run `bun install --lockfile-only --ignore-scripts`, review the
versions and integrity hashes, and save the result as strict JSON in `cursor/sdk-<version>.lock`
(`JSON.stringify(Bun.JSONC.parse(await Bun.file("bun.lock").text()), null, 2)`).
Update the conformance stand-in too. The `runtime_packages` tests check the lock against the SDK.

### Dependencies

The desktop's Rust dependencies and asset credits are in `gpui/LICENSES-DEPS.md`.
Sparkle is pinned by `scripts/sparkle.sh`. Run
`./scripts/third-party-licenses.sh` after changes to included third-party code
or assets and commit its updated notices.

## Maintainer workflow

1. Work on a branch in a separate worktree and keep commits focused. Follow
   [CLAUDE.md](CLAUDE.md) for design decisions, tests, and handover.
2. Run focused local checks only, never full suites (the lead runs those before a beta). One AI
   review pass only where a mistake could lose someone's data or break updates; none elsewhere.
3. For changes people notice, add a line under Unreleased in
   [docs/every-change.md](docs/every-change.md) (`CHANGELOG.md` is the short text a release shows) and update the matching site docs in a separate local commit. See
   [the docs map](docs/docs-map.md).
4. Commit tested work with short, factual messages. Keep credentials, personal
   paths, session metadata and AI attribution out of commits. Follow the lead's
   instructions for local integration. Sessions never push. The lead pushes
   only on the user's word.

### What branches don't edit by hand

Many branches change the box at once, so what each would bump or count is worked out instead,
and the lists they add to merge line by line:

- **Features:** `box/crates/kuvo_protocol/FEATURES` contains one name per line, sorted.
- **Compatibility requirements:** `protocol/gate-required.txt`, sorted.
- **Generated files:** `scripts/build-built.sh` exports the route vectors and
  reference from Rust. Keep the exports out of Git; edit declarations in the Rust
  protocol crate instead.
- **`docs/every-change.md`**: add lines; it's merged by union too.

## License

Kuvo is source-available for noncommercial use under the
[PolyForm Noncommercial License](LICENSE).
