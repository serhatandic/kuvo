# Writing tests in Kuvo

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

Check states, IDs, counts and routes in scenarios. Keep exact UI wording in one shared table or
snapshot per source (such as `display_words` or `box/help/questions.json`). For search, look up
the current label by ID. Still check user-entered text and file contents exactly.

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
sign-in, a retry, a duplicate delivery, a full disk. Skip exotic edge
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

When behaviour differs per agent (Claude Code, Codex, Antigravity, Grok Build, OpenCode), cover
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

From the repository root, `bash scripts/heavy.sh box node --test scripts/test_product_name.mjs` checks the name Kuvo in the app, agent instructions and guides. Its exceptions cover earlier releases and names that existing installations still use.

Older releases are stored artifacts, never rebuilt from source; use the stored bridge folder for cases that need its wire codec or process.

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

- **Another box:** `KUVO_TEST_BOX_BIN` must name a file called exactly `kuvo-box` (`kuvo-box.exe` on
  Windows), links resolved: the app's client takes a server running under any other name as not
  running, so the two never connect. Keep copies apart by folder, not by name.
- **Temp folders:** the boxes' homes are in `/tmp/kc-*` (Windows: the system's temp folder), whatever
  `TMPDIR` says, and each box gets a `TMPDIR` of its own in there. The test itself keeps your `TMPDIR`,
  except that `cargo-locked.sh test` and `cargo-box.sh test` swap one inside Kuvo's own folders (as in
  an agent's shell) for the system's; `heavy.sh` alone doesn't change it.
- **A stalled test fails by itself:** a wait (`until`) whose request gets no answer 20 s past its
  time, or ten minutes with no wait or command at all, stops the two computers. That ends the
  request; the test fails saying what it waited for and how the app reached each computer, and the
  next test runs. Long tests aren't limited: each wait and command starts the count again, and so
  does `two.went_on(…)`, for a long run of requests with neither.

`TwoComputers::start()` gives `two.b_from_a()` (B as the app on A reaches it), `two.app()` (the app on A), `two.on_b()`, `two.agents("B", …)` (B's scripted agent) and `stop_box`/`start_box`; see the harness.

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

Once a computer has started, its setup is in `run/setup.db`, and `run/link.json` has only a small part of it. In `setup-store.mjs`, `readSetup` reads all of it and `seedEarlierSetup` gives a stopped computer another one; in Rust, `kuvo_store::link::read` and `write`. A scenario that writes `run/link.json` itself after the first start is stopped with an error, as the computer wouldn't read it.

Run the tagged-home and holder cases with `KUVO_CONFORMANCE_AREA=compat` and `KUVO_CONFORMANCE_AREA=holder`; see [fixture generation and reproduction](../protocol/conformance/compat/README.md).

`protocol/conformance/what-a-change-costs.test.mjs` holds what one change of each kind sends to the other computers and saves on the disks, with short lists and with long ones (about three minutes, a debug box). It's red when a file is written the same again, when a small change writes a large file whole, when longer lists make a change dearer, and past each kind's limit. A new kind of change gets its line in `limits`: `KUVO_CHANGE_COSTS=print` shows every number. `known` has what isn't right yet, and a fix takes its line out.

`protocol/conformance/full-disk.test.mjs` fills the disk with everything the box and its keeper keep, their logs too. It mounts a small one in memory for each case, so it runs only on Linux where `sudo` asks nothing.

The Vault's test of a full disk needs a small one: on Linux, `sudo mount -t tmpfs -o size=6m,mode=1777 tmpfs /tmp/smalldisk`, then `KUVO_TEST_SMALL_DISK=/tmp/smalldisk scripts/cargo-box.sh test -p kuvo_services --lib a_full_disk` (about a minute). It fills the disk to every point a change can stop at. Without the variable it does nothing.

The full Linux round schedules each scenario file separately. Usage spans `usage`, `usage-accounts` and `usage-insights`. Updates span `updates`, `updates-switch`, `updates-trial` and `updates-install`. The Vault's list spans `vault-list`, `vault-list-imports`, `vault-list-takeover`, `vault-list-waits` and `vault-list-back`. Each part uses its own homes, so the parts can run side by side. Selecting `usage` or `updates` through the directory entry or the Windows runner still runs the whole area, and so does `vault-list` through the Windows runner.

For a release switch, run the live-turn continuity scenarios for all five coding agents (`protocol/conformance/agents-*.test.mjs`) with the previous released executable (`KUVO_CONFORMANCE_PREVIOUS_BOX_BIN`) and the candidate (`KUVO_BOX_BIN`), both copied to scratch folders: two installs of the same executable can't show backward compatibility of holder records.

Before a release, run `updates.test.mjs`, `updates-switch.test.mjs`, `updates-trial.test.mjs`, `updates-install.test.mjs`, `compat-repair.test.mjs` and `mail-numbers.test.mjs` (`npm ci` in `relay/` first) through `scripts/heavy.sh box node --test --test-concurrency=1` with the released programs copied to scratch folders (never run from where a release is staged). The `mail-numbers` area requires both `KUVO_CONFORMANCE_BETA103_BOX_BIN` and `KUVO_CONFORMANCE_BETA104_BOX_BIN` and the relay packages. Each case fails if its program or the packages are missing. The other cases that need a program skip or fail naming the variable they need (`KUVO_CONFORMANCE_BRIDGE`, `…_PREVIOUS_BOX_BIN`, `…_KEEPER_BIN`, `…_OPENCODE`, `…_BETA56_BOX_BIN`, `…_BETA66_BOX_BIN`, `…_BETA102_BOX_BIN`, `…_BETA103_BOX_BIN`, `…_BUN`). A case about how one release did something names that release's variable, not `…_PREVIOUS_BOX_BIN`: that one moves on with every release. Run them on a quiet Mac.

Also before a release, on the release box: `KUVO_BOX_BIN=<release kuvo-box> scripts/heavy.sh box node scripts/check-idle-box.mjs` (about five minutes). It fails when a box with thousands of old sessions keeps the processor busy or starts Git again and again while there is little to do.

And on a Linux computer, on the release's x86-64 Linux program (musl, as people get it): `KUVO_TEST_BIN=<release kuvo-box> scripts/cargo-box.sh test -p kuvo-box --test peers a_busy_computer_starts_and_catches_up_within_its_memory_budget -- --ignored --nocapture` (about two minutes once the test is built). It fails when a computer with much history takes 400 MiB or more while it starts and catches up. It isn't part of a debug round: a debug build takes twice as much.

To see what the box does with its files, on a Mac: `KUVO_BOX_BIN=<debug kuvo-box> scripts/heavy.sh box node scripts/measure-idle-files.mjs` (about two minutes). It prints how often a resting box, and one short turn, settle the disk, open conversation databases and look at files, and which function asks each time. Run it three times before a change and three after: how a turn's saves fall together varies.

For native Windows and WSL, cross-build unsigned binaries with `--features agent-runtime-fixture` (keep `libunwind.dll` beside `kuvo-box.exe`), then run `scripts/windows-box-check.sh "$PWD" rust-conformance --conformance <windows exe> <linux musl binary>`. It runs every indexed conformance area once per platform; append area names to select some, and put `--test-name-pattern=…` before the area name for an exact rerun. Account credentials and live-model inputs never travel to the test machine. On Windows it runs beside the person's Kuvo, which stays open: it uses half the processors, below normal priority, and gives up the test account's right to end anyone else's processes before the first test (`job.ps1`). In a linked worktree set `KUVO_HEAVY_SH` to the shared checkout's `scripts/heavy.sh`.

### The Windows setup

`scripts/desktop-pc/test-windows-setup.sh KuvoSetup-x64.exe [newer]` runs a built setup for real on the Windows build host, in an account made for the run: install, a turn, links, repair, update and both uninstalls, comparing everything of the account's that names Kuvo before and after. The steps (`setup-test/steps.ps1`) don't know whose desktop they run on; `setup-test/session.ps1` does.

Deleting a Windows account that has signed in itself makes Windows drop other accounts' app rules from its firewall, blocks included: sign a test account in (over Remote Desktop, `session.ps1 -Session own`) only on a PC that can be thrown away.
The setup test's own account never signs in, and the test compares those rules before and after and fails if one is gone (`setup-test/rules.ps1`). The setup's window is tested with `cargo test -p kuvo_windows_setup --test window -- --ignored`, in a signed-in session.

### The Linux installer

`scripts/desktop-pc/test-linux-release.sh` makes a release signed with a test key (run it for two versions), and `scripts/desktop-pc/test-install.sh <release> <newer> <test key's public half>` runs their `install.sh` for real on Linux, in WSL or a container, covering install, repair, update, refusals, bad downloads and both uninstalls with this computer's Kuvo running. Only the app and crontab are stand-ins.

### Installing from a terminal on a Mac or Windows

- **Mac:** `scripts/test_install_mac.sh [<a released app-<version>-aarch64-apple-darwin.zip>]` runs `install.sh` with a stand-in app, server, `open` and Applications folder, so the Mac's own Kuvo is never reached. With a released zip it also goes through Apple's real checks.
- **Windows:** `scripts/windows-installer.py <folder with both setups>`, then `test-install.ps1 <folder>/install.ps1` (`scripts/desktop-pc/`) in Windows PowerShell 5.1 or PowerShell 7, on any system. Nothing is installed or opened. The release runs it on the PC in 5.1. After a change, check both files' syntax for 5.1 and 7 with PSScriptAnalyzer's `PSUseCompatibleSyntax`.

### The installed app's updates

`protocol/conformance/app-updates.test.mjs` runs a real keeper, box and app folder against releases from a web server of the test's own. The app's program is a stand-in (`kuvo-app-stand-in`, from `kuvo_keeper`) that opens no window. `updater-itself.test.mjs` replaces the updater, also with one that crashes or can't read the feed (`kuvo-updater-stand-in`). Both run on a Mac too:

They need `KUVO_CONFORMANCE_APP_BIN` (the stand-in), `KUVO_CONFORMANCE_KEEPER_BIN` and `KUVO_CONFORMANCE_PREVIOUS_BOX_BIN` besides `KUVO_BOX_BIN` (`scripts/cargo-box.sh build -p kuvo-box -p kuvo_keeper --bins` builds all but the previous one); the files say the rest at their top.

For Windows and WSL, build the stand-in beside the box and run `scripts/windows-box-check.sh … --conformance … app-updates`.

`app-updates-mac.test.mjs` is the Mac's: real bundles of the stand-in, signed ad hoc and opened by macOS, swapped in an Applications folder of the test's own (with `--test-concurrency=1`). It needs `KUVO_BOX_BIN` and `KUVO_CONFORMANCE_APP_BIN`. The same with the Developer ID, in /Applications and with a real administrator's password, is `~/.kuvo-code-build/mac-update-proof/prove-updater.sh`, in the user's own Terminal.

`app-updates-real.test.mjs` does the same with built apps, which open their window, restart when Restart to Update is pressed, open as the new version the next time, and go back. It needs a screen (a signed-in desktop on Windows, Xvfb with a window manager on Linux) and the apps of three versions, as the file says at its top. Run it before a release that changes how the app updates.

### The thin client

`protocol/conformance/thin-client.mjs` is a client with no rules of its own: it reaches one box as
the desktop app does, sends what a user picked, and keeps what the box said as it said it. It makes
up no words, keeps no state of its own beyond what the box sent, reads nothing out of text, retries
nothing, and never counts, sorts or filters. `thin-client.test.mjs` drives every feature with it
against boxes on the scripted Codex.

Where a feature can't be done without the client deciding something, that's logic still living
in the app. It's a `test.todo` naming the Work Queue item that moves it to the box. Keep the client
free of rules: a gap is filed and listed, never worked around in the client. When an item lands,
turn its `test.todo` into a test.

Build the box first (`scripts/cargo-box.sh build --bin kuvo-box`), then run it with every other
`KUVO_*` unset. It starts its own boxes in private homes and stops them.

For the differential runner (`protocol/conformance/differential/`), use an offline scratch home
with synthetic data and no process records. A sequence is a JSON array such as
`[{"method":"GET","path":"kuvo/info"}]`; `{{home}}` in a body or query stands for each run's copy.
The runner returns 0 for a match, 1 for a difference and 2 for an input or launch error. For a
Claude Code conversation, see `claude-conversation.mjs` there. See the
[conversion list](architecture/rust-box.md#3-the-contract-the-box-meets).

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
