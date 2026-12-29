# Writing tests in Kuvo

A scenario should fail when the feature breaks for someone using Kuvo.
[CLAUDE.md](../CLAUDE.md) covers review and which checks to run.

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

## Write a scenario

- Name one behaviour in the user’s words, such as “a queued message survives a restart and arrives once”. Say at the top of the file what runs for real and what stands in.
- Drive a window, route, protocol message or public interface. Use real Kuvo components. Substitute only outside dependencies such as a provider, SSH, a coding agent or the clock.
- Assert what arrived, what was saved, or what the person saw. Check status, IDs, exact counts and relevant fields. Keep UI wording in one shared table or snapshot per source, such as `display_words` or `box/help/questions.json`. For search, look up the current label by ID. Check user input and file contents exactly.
- Include failures people meet, such as a restart mid-action, offline computer, expired sign-in, duplicate delivery or full disk. Cover every affected coding agent and system. Say why a case applies to only one (route scenarios use `only` and `why`).
- For a bug, reproduce the reported steps. Run the new test on the old code first and check the failure. A separate worktree makes that easy. If a test fails, decide which side is wrong before changing an assertion. Say what still needs confirming in the user’s own copy.

## Isolate each run

Use a temporary home and clear inherited Kuvo and agent paths. An agent shell can still point
`KUVO_WAKES` at live data after you change HOME. `scripts/cargo-box.sh test` clears those
variables. `scripts/heavy.sh` alone doesn’t.

A developer or test program stays disconnected from Kuvo’s public services by default.
The native programs check the version and commit stamped into the finished release.
Building with optimizations or writing a version into the home does not enable those services.
The first check logs the development default once per process.

Use a scratch home and loopback fixtures for tests. Supply `KUVO_TEST_ACCOUNT_URL`,
`KUVO_TEST_ANALYTICS_URL`, `KUVO_TEST_MARKETPLACE_CATALOG`, `KUVO_TEST_RELAY` or
`KUVO_TEST_SETUP_PORT` only for the fixtures the test needs. The release feed fixtures
keep their own signing keys and addresses.

Outside tests, a developer can name individual live addresses in `KUVO_LIVE_SERVICES`,
separated by commas. The account address `https://api.kuvo.run` grants only account calls.
Usage requires its own full address ending in `/analytics/v1/batch` and still respects the
sharing preference, `CI` and `DO_NOT_TRACK`. The signed Marketplace list, setup codes,
relay and each release download root likewise require their own exact addresses.
The Cargo test wrapper and scenario launches clear this setting.

Use a controlled clock (`workspace.set_now(NOW, cx)` or an explicit `now`) and wait for events
or bounded conditions (`cx.run_until_parked()` or `until` with a failure message). Fix a flaky
test at its cause. Sleeps and reruns hide the failure.

The pinned round runs `python3 -I scripts/check-test-waits.py COMMIT` on each merge against
its first parent. Without a commit it checks tracked edits against HEAD. For a timer that
measures a real interval or advances a paused clock, explain why the interval matters on the
same line or immediately above. Existing unchanged waits do not block a merge.

Stop only processes you started, by PID. Clean up the test’s files. In Node use `launch`,
`isolatedEnv` and `scratch` from `protocol/conformance/adapter.mjs`, or `tied(env)`,
so children end even if the test runner dies.

## Run focused checks

Run only the relevant targets. The Cargo wrappers take a build slot. Use
`scripts/heavy.sh box` for Node scenarios. Never drive the installed Mac app’s window.

Run the Cargo wrappers and the desktop bundle script directly. They queue each build
and release its slot before the next phase. A command inside another lane can take
a free slot immediately. If it would wait, it exits 75. Run it on its own.

Use `scripts/heavy.sh observe <command>` for a passive watch or long memory sample.
One observation can run alongside the two test jobs, with the usual memory check
and a default limit of 90 minutes. Keep compiles and tests in their own lanes.

```sh
scripts/cargo-box.sh test -p kuvo-box --test info
scripts/test-box.sh -p kuvo_store --test golden
(cd gpui && ../scripts/cargo-locked.sh test -p kuvo --test send_while_working)
```

From the repository root, `bash scripts/heavy.sh box node --test scripts/test_product_name.mjs` checks the name Kuvo in the app, agent instructions and guides. Its exceptions cover earlier releases and names that existing installations still use.

Older releases are stored artifacts, never rebuilt from source; use the stored bridge folder for cases that need its wire codec or process.

For the embedded guide, run [both help checks](../box/help/README.md).
For storage declarations and the pages checked against them, use
`scripts/cargo-box.sh test -p kuvo_store --test kept --test storage`. The entire kept-files
page is generated. After editing the declarations, regenerate it with
`KUVO_TEST_WRITE_KEPT=1 scripts/cargo-box.sh test -p kuvo_store --test kept the_page`.
For the usage event list run `scripts/cargo-box.sh test -p kuvo_telemetry --test catalog the_published_page`.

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
  scripts/heavy.sh box node --test protocol/conformance/two-boxes.test.mjs
```

For a current installer joining an older main, set `KUVO_LEAD_BIN` to a **debug build of that version** in a scratch folder. Run `joining-approved.test.mjs` to exercise approval through the local setup code service and `work-elsewhere.test.mjs` to exercise remote work. A release such as beta.105 ignores both `KUVO_TEST_SETUP_PORT` and `KUVO_TEST_INVITATIONS` even when the WebSocket relay is local. The scenario adapter rejects a program under test that would contact public account or usage services. Use the same release’s debug build for older peers too. On macOS, historical pre-paired releases can run under the adapter’s loopback-only sandbox, which also covers older residents a keeper starts. Elsewhere these live programs fail the check before launch.

For a scenario that reopens a moved project with a stand-in agent on the previous release, set
`KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN` to a scratch copy of that release’s debug build for
the system running the test. Linux needs a Linux build. The scenario names the missing fixture
when skipped. The shared round takes it from `LEAD_BOX` and reports missing coverage even if
the rest of the file passes. Keep `KUVO_CONFORMANCE_PREVIOUS_BOX_BIN` for released programs.

For a named beta, use the exact version even when another release is newer. The scenarios with
scripted agents use `KUVO_CONFORMANCE_BETA105_BOX_BIN` and `KUVO_CONFORMANCE_BETA106_BOX_BIN`
for those versions' debug builds on the test platform. The older mail and removal cases use
`KUVO_CONFORMANCE_BETA104_BOX_BIN` for the released executable. An individual test skips with
the missing variable in its reason. The shared round reports missing coverage as a failure.

Once a computer has started, its setup is in `run/setup.db`, and `run/link.json` has only a small part of it. In `setup-store.mjs`, `readSetup` reads all of it and `seedEarlierSetup` gives a stopped computer another one; in Rust, `kuvo_store::link::read` and `write`. A scenario that writes `run/link.json` itself after the first start is stopped with an error, as the computer wouldn't read it.

Run the tagged-home and holder cases with `KUVO_CONFORMANCE_AREA=compat` and `KUVO_CONFORMANCE_AREA=holder`; see [fixture generation and reproduction](../protocol/conformance/compat/README.md).

`protocol/conformance/what-a-change-costs.test.mjs` holds what one change of each kind sends to the other computers and saves on the disks, with short lists and with long ones (about three minutes, a debug box). It's red when a file is written the same again, when a small change writes a large file whole, when longer lists make a change dearer, and past each kind's limit. A new kind of change gets its line in `limits`: `KUVO_CHANGE_COSTS=print` shows every number. `known` has what isn't right yet, and a fix takes its line out.

`protocol/conformance/full-disk.test.mjs` fills the disk with everything the box and its keeper keep, their logs too. It mounts a small one in memory for each case, so it runs only on Linux where `sudo` asks nothing.

The Vault's test of a full disk needs a small one: on Linux, `sudo mount -t tmpfs -o size=6m,mode=1777 tmpfs /tmp/smalldisk`, then `KUVO_TEST_SMALL_DISK=/tmp/smalldisk scripts/cargo-box.sh test -p kuvo_services --lib a_full_disk` (about a minute). It fills the disk to every point a change can stop at. Without the variable it does nothing.

The full Linux round schedules each scenario file separately. Usage spans `usage`, `usage-accounts` and `usage-insights`. Updates span `updates`, `updates-switch`, `updates-trial` and `updates-install`. The Vault's list spans `vault-list`, `vault-list-imports`, `vault-list-takeover`, `vault-list-waits` and `vault-list-back`. Each part uses its own homes, so the parts can run side by side. Selecting `usage` or `updates` through the directory entry or the Windows runner still runs the whole area, and so does `vault-list` through the Windows runner.

For a release switch, run the live-turn continuity scenarios for all five coding agents (`protocol/conformance/agents-*.test.mjs`) with the previous released executable (`KUVO_CONFORMANCE_PREVIOUS_BOX_BIN`) and the candidate (`KUVO_BOX_BIN`), both copied to scratch folders: two installs of the same executable can't show backward compatibility of holder records.

Before a release, run `updates.test.mjs`, `updates-switch.test.mjs`, `updates-trial.test.mjs`, `updates-install.test.mjs`, `compat-repair.test.mjs` and `mail-numbers.test.mjs` (`npm ci` in `relay/` first) through `scripts/heavy.sh box node --test --test-concurrency=1` with the released programs copied to scratch folders (never run from where a release is staged). The `mail-numbers` area skips without `KUVO_CONFORMANCE_BETA104_BOX_BIN` and requires the relay packages. The other cases that need a program skip or fail naming the variable they need (`KUVO_CONFORMANCE_BRIDGE`, `…_PREVIOUS_BOX_BIN`, `…_KEEPER_BIN`, `…_OPENCODE`, `…_BUN`). A case about how one release did something names that release's variable, not `…_PREVIOUS_BOX_BIN`: that one moves on with every release. Run them on a quiet Mac.

Also before a release, on the release box: `KUVO_BOX_BIN=<release kuvo-box> scripts/heavy.sh box node scripts/check-idle-box.mjs` (about five minutes). It fails when a box with thousands of old sessions keeps the processor busy or starts Git again and again while there is little to do.

And on a Linux computer, on the release's x86-64 Linux program (musl, as people get it): `KUVO_TEST_BIN=<release kuvo-box> scripts/cargo-box.sh test -p kuvo-box --test peers a_busy_computer_starts_and_catches_up_within_its_memory_budget -- --ignored --nocapture` (about two minutes once the test is built). It fails when a computer with much history takes 400 MiB or more while it starts and catches up. It isn't part of a debug round: a debug build takes twice as much.

On Mac and Linux, run `KUVO_TEST_BIN=<release kuvo-box> scripts/cargo-box.sh test -p kuvo-box --test peers a_long_history_stays_within_the_residents_memory_budget -- --ignored --nocapture`. With the sidebar open and one old Work Queue item read, the program must settle below 180 MiB (Mac footprint or Linux anonymous resident memory). The budget stays the same as the history grows.

On Mac, with `KUVO_TEST_BIN` unset, run `scripts/cargo-box.sh test --release --features agent-runtime-fixture -p kuvo-box --test peers after_closing_busy_conversations -- --ignored --nocapture`. This runs ten stand-in turns twice with the sidebar and a full Work Queue open. Relative to the sidebar alone, the test allows 24 MiB more live allocations during work and 64 MiB more heap including fragmentation after closing. It measures the test process with `vmmap -summary` and reports the whole footprint separately. macOS can still count empty large mappings there until it reclaims them.

To see what the box does with its files, on a Mac: `KUVO_BOX_BIN=<debug kuvo-box> scripts/heavy.sh observe node scripts/measure-idle-files.mjs` (about two minutes). It prints how often a resting box, and one short turn, settle the disk, open conversation databases and look at files, and which function asks each time. Run it three times before a change and three after: how a turn's saves fall together varies.

For native Windows and WSL, cross-build unsigned binaries with `--features agent-runtime-fixture` (keep `libunwind.dll` beside `kuvo-box.exe`), then run `scripts/windows-box-check.sh "$PWD" rust-conformance --conformance <windows exe> <linux musl binary>`. It runs every indexed conformance area once per platform; append area names to select some, and put `--test-name-pattern=…` before the area name for an exact rerun. Account credentials and live-model inputs never travel to the test machine. On Windows it runs beside the person's Kuvo, which stays open: it uses half the processors, below normal priority, and gives up the test account's right to end anyone else's processes before the first test (`job.ps1`). The runner uses its own `scripts/heavy.sh` unless `KUVO_HEAVY_SH` overrides it.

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

After building the box, run in a shell clear of inherited Kuvo settings.

```sh
KUVO_BOX_BIN="$PWD/box/target/debug/kuvo-box" scripts/heavy.sh box node --test protocol/conformance/thin-client.test.mjs
```

For the differential runner (`protocol/conformance/differential/`), use an offline scratch home
with synthetic data and no process records. A sequence is a JSON array such as
`[{"method":"GET","path":"kuvo/info"}]`; `{{home}}` in a body or query stands for each run's copy.
The runner returns 0 for a match, 1 for a difference and 2 for an input or launch error. For a
Claude Code conversation, see `claude-conversation.mjs` there. See the
[conversion list](architecture/rust-box.md#3-the-contract-the-box-meets).

### One Mac round for several merges

A local runner can call `scripts/test-round.sh LOGS RUNNER N "crates" "scenarios"`
and append more triples of merge number, crates and scenarios. Use absolute paths
for LOGS and RUNNER. Start after the commits are in main. The script pins HEAD
before waiting for compile results. Every requested merge must be in that history.
A repeat can use `WAIT` for the first compile log. The first number names the
summary. Crates and scenarios run once each, including the usual store, settings
and app route checks. Use a new number for each independent round.

The app suite and `kuvo-box` go first when selected. As either finishes, the
next crate can start. The two jobs use the usual Cargo wrappers, so one crate
can compile while another runs. Read the summary by crate name, as results
arrive in completion order. Scenarios still wait for all Rust and Helper tests.

The merge prepares vectors with `python3 -I scripts/round-build.py routes "$(git rev-parse HEAD)"`.
The round reuses checked copies in a detached checkout. Under
`~/.kuvo-code-build/test-rounds` the last two snapshots of each kind keep
only the three route exports, the debug programs or the fixture program.
A different commit, toolchain, build flags or feature selection gets a separate
build. Cargo still owns every target directory. A canceled or damaged entry
must be rebuilt. The runner receives `--pinned` with `H`, `W`, `N`, `D`, `S`,
`CR`, `CO` and the app options. It supplies the Mac's private fixtures and
scenario commands, then sources `scripts/round-tests.sh`. Only use `SNAP=0`
for a checkout held fixed by the caller.
