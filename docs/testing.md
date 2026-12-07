# Writing tests in Kuvo Code

Read this before writing a test. Tests are the main automated guard (an AI review runs only where
a mistake could lose someone's data or break updates; the user tests by hand). A test is worth having only if it fails when the feature breaks
for a user.

Where tests live:

- **Box** (Rust): process-level tests in `box/crates/<crate>/tests/`, using a scratch home.
- **Conformance** (Node, native box): `protocol/conformance/*.test.mjs` and shared route
  scenarios in `box/test/fixtures/routes/`. Stand-ins live in `protocol/conformance/stand-ins/`.
- **Desktop** (Rust): `gpui/kuvo/tests/*.rs` (views, against the stand-in box `kuvo::stand_in`),
  `gpui/kuvo_box/tests/*.rs` (the client of a box). The stand-in is held to the box's route contract
  (`kuvo_protocol`, the shapes the real box is built from): every request the app sends it and every
  answer it gives is checked, and a test that meets one the real box wouldn't give stops its run,
  naming the route and the field. Fix the stand-in (or the app's request); where the real box sends
  more than its contract says, add it to `kuvo_protocol`'s Rust additions. A test playing a newer
  box says so (`StandIn::newer_than_today`). With `STAND_IN_DRIFT=list` set the run carries on and
  lists every drift instead. It can't see the app reading a field no box sends: that still needs a
  real box (`two_computers`).

## 1. Test what the user gets

Assert what the app shows, keeps, sends or does: a route's answer, the message delivered, the file
on disk, the text in the view. Not which function was called or what a private field holds.

For every test ask: **would this fail if the feature broke for a user?** If not, delete it.

Good (`gpui/kuvo/tests/send_while_working.rs`): keys and clicks go through the window, and the test
checks the queue the box keeps, so every client would show the same.

## 2. Prove it bites

A new test must fail on the old code, for the right reason. Check it cheaply:

- Revert the one line of the fix (or comment out the feature's call), run the test, see it fail
  with the message you expect, put the line back.
- Or run the new test file in a checkout of main (`git worktree add`, copy the test file in).

A test that passes with the feature deleted protects nothing.

A user's bug: reproduce it the way they saw it where you can (a demo copy, their log or steps). A
fix to a nearby test isn't a fix to their bug. Until the user confirms it in their own copy, report
it as merged and not yet seen, not as fixed.

## 3. Use the real components

Stub only what's outside or unpredictable: the network, OpenCode's server, SSH, a coding
agent's CLI, the clock. Everything of ours runs for real. The repo already has stand-ins for those:
the scripted agent and stand-in OpenCode in `protocol/conformance`, `kuvo::stand_in::StandIn` in Rust.

- No mocks of our own modules.
- Never assert that a stub returned what it was given. Assert what our code did with it.

## 4. Go through the real boundary

Drive the feature the way a client or user does: a route (`PATCH kuvo/bots/…`), a protocol message,
the box's public functions, the app's view state and window events. Not private helpers. A test
through the boundary survives a refactor; one through the insides breaks on every refactor and
still misses the real bug.

## 5. One behaviour per test, named as the scenario

Name it in plain words, as the user would describe it:

- "a queued message survives a box restart and is delivered once"
- not "test_queue_2" or "handles restart correctly"

A file opens with a short comment saying what it covers and what's real and what's a stand-in
(see the top of a conformance scenario).

## 6. Exact, meaningful assertions

- Check the whole relevant result: the status and the answer's fields, the exact text shown, the
  count ("delivered once" means `toHaveLength(1)`, not "at least one").
- "No error" or "is truthy" is not an assertion about a user outcome.
- When a test fails, first decide whether the code or the test is wrong. Never loosen an assertion
  about what the user gets to make it pass.

## 7. The failures users actually hit

Cover the paths people meet: a restart mid-action, a computer offline, a slow box, an expired
sign-in, a retry, a duplicate delivery, a full disk . Skip exotic edge
cases that need several coincidences.

## 8. Deterministic

- No sleeps, retries or wall-clock waits. Inject time (`workspace.set_now(NOW, cx)` in Rust; pass
  `now` into the box function) and wait on events or a condition (`cx.run_until_parked()`; a bounded
  `until(condition, "what")` helper that fails with a message).
- Each test runs alone, in its own temp home, with every `KUVO_*` it doesn't set unset. Never the
  real `~/.kuvo-code`: the native conformance adapter uses a private user home.
- Stop every process you start, by its PID; remove your folders.
  Test boxes die with their run, and so does whatever a conformance case or a script starts through `protocol/conformance/adapter.mjs` (`launch`, `isolatedEnv`, `scratch`), even
  when it's killed with -9: start yours through those helpers, or with `tied(env)`.
- A flaky test is a bug: fix the cause, never retry it.

## 9. Every agent

When behaviour differs per agent (Claude Code, Codex, Antigravity, Grok, Cursor, OpenCode), cover
each kind, or say in the test file which can't apply and why. The same for Mac box versus Linux
machine (route scenarios: `"only": "mac"` with a `"why"`).

## 10. Few and strong

A few tests that catch real breakage beat many that don't. Skip trivial getters, wiring, and pixel
nitpicks: shots cover looks, and a visual fix gets a look before and after.

## 11. Running

Only what you changed and what uses it, never the full suite (the lead runs the full ones before a beta). Run them locally
through `scripts/heavy.sh` (the scripts below take its slots). Linux checks run on lokum,
never hetzner; Windows checks use `scripts/windows-box-check.sh --conformance`.

```sh
scripts/cargo-box.sh test -p kuvo-box --test info
scripts/test-box.sh -p kuvo_store --test golden
cd gpui && ../scripts/cargo-locked.sh test -p kuvo --test send_while_working
```

Run `scripts/route-shapes.sh` for the external protocol route table. Older releases are
stored artifacts, never rebuilt from source. Use the stored bridge folder for the
conformance cases that require its wire codec or process.

For changes to the build-lane helper, `python3 scripts/test_heavy.py` exercises its
queue and lock behaviour using scratch locks. For private feed pruning,
`python3 scripts/test_private_feed.py` needs Node.

Run compile checks for what you touched (`cargo-locked.sh check` or `cargo-box.sh check`).
Never drive the Mac app's window from a test.

### Two computers

Anything that can happen across computers (a conversation, bot, file, browser, account or setting
on another computer than the app's) is tested on two real boxes, never the stand-in alone.
`gpui/kuvo_box/tests/two_computers/harness.rs` starts two Rust boxes in temp homes and joins them
as a real setup joins (`protocol/conformance/two-computers.mjs`: the conformance bench's own steps).
The app's client is on A, as the app on A has it; B is reached as the app reaches another computer.
Both boxes go with the test, even when it panics or is killed. Build the box first
(`scripts/cargo-box.sh build -p kuvo-box`). To give B a browser, set `KUVO_TEST_CHROME_BUILD` to a
Chrome for Testing build.

```rust
let two = TwoComputers::start();
two.agents("B", "agents.seed", json!(["ses_x", { "directory": two.b.home }])); // B's scripted agent
std::fs::create_dir_all(two.b.home.join("bots/bot_x"))?;                      // B's files
let b = two.b_from_a();       // B, as a conversation, panel or Settings page on A reaches it
let said = two.app().bots_said()?;                  // the app on A; `two.on_b()`: B on its own
two.stop_box("B"); two.start_box("B");              // B switched off, and back in the same home
```

```sh
cd gpui && ../scripts/cargo-locked.sh test -p kuvo_box --test two_computers
```

### Box conformance

Generate the route table with `scripts/route-shapes.sh` and build the native program
with `scripts/cargo-box.sh build -p kuvo-box`. Use Node 24. Scenarios involving a
released TypeScript program use the signed artifact and its runtime:
`KUVO_CONFORMANCE_BRIDGE` names the stored release directory and
`KUVO_CONFORMANCE_BUN` names Bun. The released Claude bridge fixture optionally
needs its separately installed SDK (`KUVO_CONFORMANCE_CLAUDE_MODULES`).

```sh
KUVO_BOX_BIN=box/target/debug/kuvo-box KUVO_CONFORMANCE_BRIDGE=/path/to/stored/bridge \
  node --test protocol/conformance/two-boxes.test.mjs
```

Run the tagged-home and holder cases with `KUVO_CONFORMANCE_AREA=compat` and `KUVO_CONFORMANCE_AREA=holder`; see [fixture generation and reproduction](../protocol/conformance/compat/README.md).

For a release switch, run the live-turn continuity scenarios for all six coding agents with
the previous released Rust executable and the candidate, copied to scratch folders. Two
installs of the same executable cannot establish backward compatibility of holder records.
The Codex legacy-welcome regression also runs without a predecessor executable. Set
`KUVO_CONFORMANCE_OPENCODE` to the pinned OpenCode executable for its case.

```sh
KUVO_BOX_BIN=box/target/debug/kuvo-box \
KUVO_CONFORMANCE_PREVIOUS_BOX_BIN=/path/to/scratch/previous/kuvo-box \
scripts/heavy.sh box node --test --test-concurrency=1 \
  --test-name-pattern='a resident adopts a signed-in Codex holder|the Rust keeper keeps a Codex turn|the Rust keeper keeps an actual Claude adapter turn|a Cursor turn held on an absolute gate|the Rust keeper keeps a Grok turn|Antigravity.s record children and parent finish once|a Rust keeper keeps an OpenCode Auto parent' \
  protocol/conformance/agents-{codex,claude,cursor,grok,antigravity,opencode}.test.mjs
```

Before a release, run the update and repair files with the released programs, copied to scratch
folders (never run from where a release is staged). Without them the cases that update a real
earlier release are skipped, or fail naming what they need. `KUVO_CONFORMANCE_BRIDGE` is the
folder with the stored bridge's `boxes.json` and its `box-<version>.tar.gz`;
`KUVO_CONFORMANCE_PREVIOUS_BOX_BIN`, the release people run now;
`KUVO_CONFORMANCE_BETA56_BOX_BIN`, beta.56's; `KUVO_CONFORMANCE_OPENCODE`, the engine the bridge's
manifest pins. Bun is the one in `~/.bun`, or `KUVO_CONFORMANCE_BUN`. Run them on a quiet Mac: the large Work Queue case has a minute for a debug build's
start.

```sh
scripts/cargo-box.sh build -p kuvo-box -p kuvo_keeper --bins
KUVO_BOX_BIN=$PWD/box/target/debug/kuvo-box \
KUVO_CONFORMANCE_KEEPER_BIN=$PWD/box/target/debug/kuvo-keeper \
KUVO_CONFORMANCE_BRIDGE=/path/to/scratch/bridge \
KUVO_CONFORMANCE_OPENCODE=/path/to/scratch/opencode \
KUVO_CONFORMANCE_PREVIOUS_BOX_BIN=/path/to/scratch/previous/kuvo-box \
KUVO_CONFORMANCE_BETA56_BOX_BIN=/path/to/scratch/beta56/kuvo-box \
scripts/heavy.sh box node --test --test-concurrency=1 \
  protocol/conformance/updates.test.mjs protocol/conformance/compat-repair.test.mjs
```

For native Windows and WSL, cross-build unsigned Rust binaries with
`--features agent-runtime-fixture`. Keep the native gnullvm build's
`libunwind.dll` beside `kuvo-box.exe`. For the SSH installation cases, build
with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_STRIP=symbols
CARGO_PROFILE_DEV_OPT_LEVEL=1` so the binary fits the installer's 128 MiB
limit. Then run:

```sh
scripts/windows-box-check.sh "$PWD" rust-conformance --conformance \
  box/target/x86_64-pc-windows-gnullvm/debug/kuvo-box.exe \
  box/target/x86_64-unknown-linux-musl/debug/kuvo-box
```

This takes the PC lane separately for each platform, runs every indexed
conformance area (and any additional test files) once, and prints both
summaries. Append area names to select only those cases. It stages the
generated vectors, compatibility fixtures and pinned public runtimes in
disposable test directories; account credentials and live-model inputs do
not travel to the test machine. Set `KUVO_HEAVY_SH` to the shared checkout's
`scripts/heavy.sh` when running from a linked worktree.
For an exact rerun, place Node's `--test-name-pattern=…` before the area name.

### The Windows setup

`scripts/desktop-pc/test-windows-setup.sh KuvoSetup-x64.exe [newer]` runs a built setup for real on the Windows build host, in an account made for the run: install, a turn, links, repair, update and both uninstalls, comparing everything of the account's that names Kuvo before and after. The steps (`setup-test/steps.ps1`) don't know whose desktop they run on; `setup-test/session.ps1` does.

Deleting a Windows account that has signed in itself makes Windows drop other accounts' app rules from its firewall, blocks included: sign a test account in (over Remote Desktop, `session.ps1 -Session own`) only on a PC that can be thrown away.
The setup test's own account never signs in, and the test compares those rules before and after and fails if one is gone (`setup-test/rules.ps1`). The setup's window is tested with `cargo test -p kuvo_windows_setup --test window -- --ignored`, in a signed-in session.

### The Linux installer

`scripts/desktop-pc/test-linux-release.sh` makes a release signed with a test key (run it for two versions), and `scripts/desktop-pc/test-install.sh <release> <newer> <test key's public half>` runs their `install.sh` for real on Linux, in WSL or a container: install, repair, update, an older one refused, cut and changed downloads, no network, no space, and both uninstalls with this computer's Kuvo running. Only the app and crontab are stand-ins, and GitHub is a web server on that computer.

### The installed app's updates

`protocol/conformance/app-updates.test.mjs` runs a real keeper, box and app folder against releases from a web server of the test's own. The app's program is a stand-in (`kuvo-app-stand-in`, from `kuvo_keeper`) that opens no window. `updater-itself.test.mjs` replaces the updater itself, with one that crashes or can't read the feed (`kuvo-updater-stand-in`) among them. Both run on a Mac too:

```sh
scripts/cargo-box.sh build -p kuvo-box -p kuvo_keeper --bins
KUVO_BOX_BIN=$PWD/box/target/debug/kuvo-box KUVO_CONFORMANCE_APP_BIN=$PWD/box/target/debug/kuvo-app-stand-in \
KUVO_CONFORMANCE_KEEPER_BIN=$PWD/box/target/debug/kuvo-keeper \
KUVO_CONFORMANCE_PREVIOUS_BOX_BIN=/path/to/a/released/kuvo-box \
scripts/heavy.sh box node --test protocol/conformance/app-updates.test.mjs protocol/conformance/updater-itself.test.mjs
```

For Windows and WSL, build the stand-in beside the box and run `scripts/windows-box-check.sh … --conformance … app-updates`.

`app-updates-real.test.mjs` does the same with built apps, which open their window, restart when Restart to Update is pressed, open as the new version the next time, and go back. It needs a screen (a signed-in desktop on Windows, Xvfb with a window manager on Linux) and the apps of three versions, as the file says at its top. Run it before a release that changes how the app updates.

### The thin client

`protocol/conformance/thin-client.mjs` is a client with no rules of its own: it reaches one box as
the desktop app does, sends what a user picked, and keeps what the box said as it said it. It makes
up no words, keeps no state of its own beyond what the box sent, reads nothing out of text, retries
nothing, and never counts, sorts or filters. `thin-client.test.mjs` drives every feature with it
against boxes on the scripted Codex: projects and conversations (a turn, the queue, Stop, a
permission ask), the sidebar's lists and what's at work, a conversation's Activity and its
subagents, every Settings page by kind, accounts and usage, computers, the Work Queue, bots and
the bell.

Where a feature can't be done without the client deciding something, that's logic still living
in the app. It's a `test.todo` naming the Work Queue item that moves it to the box. Keep the client
free of rules: a gap is filed and listed, never worked around in the client. When an item lands,
turn its `test.todo` into a test.

Build the box first (`scripts/cargo-box.sh build --bin kuvo-box`), then run it with every other
`KUVO_*` unset. It starts its own boxes in private homes and stops them; about 20 seconds.

```sh
KUVO_BOX_BIN=box/target/debug/kuvo-box node --test protocol/conformance/thin-client.test.mjs
```

For the differential runner, use an offline scratch home with synthetic data and no process
records. A sequence is a JSON array such as `[{"method":"GET","path":"kuvo/info"}]`. Use
`{{home}}` in a body or query to refer to each run's copy. The runner returns 0 for a match,
1 for a difference and 2 for an input or launch error. For a Claude Code conversation, see
`protocol/conformance/differential/claude-conversation.mjs`. See the
[conversion list](architecture/rust-box.md#3-the-contract-the-rust-box-meets).

## Anti-patterns

- **Snapshot everything**: a giant snapshot gets re-recorded on every change and asserts nothing in
  particular. Name the fields that matter.
- **Asserting calls**: `expect(sendSpy).toHaveBeenCalledWith(…)` on our own module. Assert the
  message that arrived instead.
- **Passes with the feature deleted**: e.g. only checking that a route returns 200, or that a list
  "contains" an item the fixture put there.
- **Sleeping for "eventually"**: `await sleep(500); expect(…)`. Wait on the event or condition.
- **Catch-all**: `try { … } catch {}` around the action, or a test that accepts either outcome.
- **Order and the machine**: a test that needs another to run first, or reads the real
  `~/.kuvo-code`, `HOME`, the network or the time of day.
