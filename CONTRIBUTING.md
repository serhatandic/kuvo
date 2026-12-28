# Contributing to Kuvo

Kuvo is a desktop app for Mac, Windows and Linux.

Kuvo does not accept outside pull requests or code contributions.
Bug reports and ideas are welcome as [GitHub issues](https://github.com/serhatandic/kuvo/issues).
Report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

Maintainers work in separate worktrees. Read [the session rules](CLAUDE.md) and
[How Kuvo works](docs/architecture/how-kuvo-works.md). Keep the UI native, prefer system
frameworks and run each coding agent unmodified.

## Maintainer development setup

Development happens on a Mac, which also starts the Windows and Linux builds.
For the Mac app use Apple silicon, macOS 26 or later, Xcode 27 or later, Rust and Node 24.
See [GPUI local runs](gpui/README.md) for toolchain setup, stand-ins, gallery, shots and PC builds.

```sh
# From the repository root
scripts/cargo-box.sh build -p kuvo-box
(cd gpui && ../scripts/cargo-locked.sh build -p kuvo)
```

For a public release or beta use [the release guide](docs/releases.md).
`scripts/private-feed.sh` is for the separate private channel.

A local Mac bundle needs the six staged box programs. Use an existing stage for
the source you want to try, or run `scripts/rust-release.sh "$VERSION" "$BRIDGE"`
with a new version and the stored signed bridge directory ([release inputs](docs/releases.md#what-it-builds-on)).
For the default staging location, with VERSION set to the staged version, run

```sh
VERSION="$VERSION" RUST_PROGRAMS="$HOME/.kuvo-code-build/rust-release/$VERSION/programs" \
  scripts/build-desktop-app.sh
scripts/check-desktop-app.sh --run build/Kuvo.app
```

The bundle at `build/Kuvo.app` is signed ad hoc by default. Its ID is `run.kuvo.code.dev`
and the Helper’s is `run.kuvo.code.dev.box`. Keep those IDs separate from the installed
release. The check runs a copy in a home of its own. Use `scripts/build-dmg.sh` to package it.

To try a new demo folder, run the app once to set it up. Start its box by hand in a
second terminal, then open the app again in the first.

```sh
export KUVO_DEMO_MACHINE_ROOT=.kuvo-code-dev
build/Kuvo.app/Contents/MacOS/kuvo                                              # sets it up
KUVO_HOME="$HOME/.kuvo-code-dev" "$HOME/.kuvo-code-dev/bin/kuvo-box" serve       # in another Terminal: runs until Ctrl-C
build/Kuvo.app/Contents/MacOS/kuvo
```

That's enough for setting up, the app and work on this Mac. In this demo the Helper does not run, so
there’s no menu bar item, Keychain access through the Helper or system permission prompt.
The demo doesn’t update itself or join your other computers. Try those
with a signed release, on a Mac or in an account kept for it.

The keeper's plain files are in `box/resources/keeper`. Keep the compatibility
engine marker `@ENGINE@` where the packager expects it.

## Tests

Run `scripts/heavy.sh box node --test scripts/test_product_name.mjs` after changing text the app or agents use.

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

### Build slots and caches

Run a wrapper once and let it queue. `scripts/heavy.sh status` shows holders and waiters.
`KUVO_HEAVY_WAIT=0` exits 75 instead of waiting. `KUVO_HEAVY_LIMIT` sets the run time
limit (for example `90m`). Only releases use high priority. Use `KUVO_HEAVY_LOW=1` for
lower process priority.

On macOS the wrappers share intermediate files for ordinary development builds
in `~/.kuvo-code/build/rust` and `~/.kuvo-code/build/rust-box`. Final executables stay
in each checkout’s `target/`. Let the wrapper select and prune its cache. Never point
plain Cargo there. Release, cross and custom target builds stay separate.
`KUVO_SHARED_CARGO=0` opts out. Shared builds omit debug info. For source locations
set `CARGO_PROFILE_DEV_DEBUG=2` or, for tests alone, `CARGO_PROFILE_TEST_DEBUG=2`.
Changing profiles can rebuild dependencies.

With Node 24 on the Mac, select a test target (`--lib` or `--test NAME`) so the wrapper
can release the compile slot and run the copied test in a `box` slot. Doctests, custom
runners and an enclosing Rust slot can keep that slot occupied through execution.
See `scripts/cargo-tests.mjs` for nextest and other exceptions.

The wrappers call `scripts/compile-limit.sh` to stop a single crate using too much
processor time or memory. Check the named crate before changing `KUVO_COMPILE_MINUTES`
or `KUVO_COMPILE_GB`. Optimized builds and CI are exempt. Where sccache is configured,
let `scripts/sccache-server.sh` start it with the system temp directory. A session's
temporary folder can disappear while the server is still running.

### Route scenarios

The native conformance runner reads `box/test/fixtures/routes/*.json` and the
Rust-generated route table (`protocol/vectors/routes`). Add a scenario with
`name` and `steps`, setting up fixture inputs, sending a real route request and
asserting its response. Each reply is held to the schema in
`box/crates/kuvo_protocol`. Routes and their advertised features are declared
there; `scripts/route-shapes.sh` writes the table and `protocol/ROUTES.md`.
`scripts/route-vectors.sh` refreshes integration and MCP catalog fixtures.
The protocol document contains only rules that a route cannot express.

## Where to work

[How Kuvo works](docs/architecture/how-kuvo-works.md) maps features to crates.
The desktop is in `gpui/`. The Mac’s signed helper and `kuvo-keys` are built by
`scripts/build-helper.sh` from `mac/helper/`. See the [account service](account/README.md)
and [relay](relay/README.md) for their separate setup and tests.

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
after it as `[review YYYY-MM-DD]`. Their items are in PROTOCOL.md's "For released Macs" (Kuvo Code 0.5
to 0.7.2, and 0.8.0-beta.1), and `scripts/compat.sh 0.7` (or `beta.1`, `beta.30`, `layout.4`)
lists one version's. Don't add new ones.
Keep the last sentence of an old marker consistent with its kind in `protocol/compat-kinds.txt`. Preserve files shipped byte for byte.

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
- **Grok Build** (still `cursor` in code and saved files): Cursor's SDK (`@cursor/sdk`), in a small pinned Bun sidecar; its sign-in and agents in `agents/cursor`.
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

## Before handing over

Follow [the session rules](CLAUDE.md) for checks, review and Git. For a visible change,
add a line under Unreleased in [every change](docs/every-change.md) and check
[the docs map](docs/docs-map.md). Report which site pages need updating. Edit them
only on a website task.

### Shared lists and generated files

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
