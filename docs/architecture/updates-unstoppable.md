# Updates that cannot get stuck

**Decision (#5522, approved):** Update below the running box. Each computer's
own keeper (`kuvo_keeper`) fetches and stages the signed release from the feed,
and switches by itself at the release's signed time. The native keeper or Unix
`kuvo-start` handles trials and rollback. The resident (`kuvo-box/src/updates.rs`)
only reports status. The relay carries mail, not the target.

Past cases: missed switch (#5507, 68856aa9f); Outputs startup timeout (#5488,
0b02947ad); Codex holder takeover (#5379, 3f8a62e2e; #5514, 9ad793438);
returning computer blocked (“operation would block”); long migration copy
(#5129 and related fixes, 8d4b56fa0); old main stuck at the preparation wait
([changelog](../../CHANGELOG.md)). Today one Linux computer remains on
beta.57, others beta.59; SSH times out at the banner. Queue-copy overload
is suspected, not proven.

## One updater per computer

- Extract a separate, small Rust keeper from `kuvo_keeper`. It owns download,
  staging, switching and rollback. No resident, peer, queue, link, agent or
  app dependency. Check the installed channel's feed (public or private) on
  startup and every five minutes, with jitter, deadlines and backoff.
  Private installs keep their channel URL; beta installs follow
  `boxes.json` on the fixed `beta` tag (GitHub's latest skips prereleases)
  and stable installs `boxes.json` on the latest stable release (the table
  is `CHANNELS` in `kuvo_keeper/src/updater.rs`). When a stable release
  arrives, both feeds start at that release.
- Reuse signed `box/1` manifests, platform pack SHA-256, checked file lists
  and bounded self-tests. Both online and offline public keys are pinned. Stream packs to disk. Reject unsigned, non-spreading, older
  or changed same-version releases, except existing signed migration steps.
  Keep the last good release; refuse failed trials by digest, never block
  newer releases. Confirm the new resident answers; restore code, not work.
- Every published signed manifest carries an absolute UTC `switchAt`.
  Each keeper prepares the newest signed candidate as soon as it sees it and
  switches at that time, or as soon as preparation finishes after it. The
  deadline is signed, so restarts and away computers need no local catch-up
  timer. No main, readiness barrier, peer offers or switch mail. Mixed
  versions work until each computer catches up.
- Drop regular peer pack transport. A computer that can reach its peers but
  not the release feed must regain feed access to update; the keeper records
  prolonged feed failure and the app shows the reason by computer name.
  Existing authenticated installer repair for legacy installations remains.

## Recovery from stuck processes

Keep holders separate. If recovery
preparation stalls, fence restarts and stop old owned workers after bounded
grace, forcibly by verified identity if needed. Prove old writers gone
before swap. Finish preparation without them; on failure restart the last
good release and retry. Keep compatible holders; forced recovery may interrupt
work, never erase or replay it. Respect deliberate Stop, uninstall and restore,
not stale update stop marks, abandoned locks or interrupted trials.

Install a tiny stable rescue launcher outside selected releases (launchd on
Mac, periodic cron plus reboot on Linux, Task Scheduler on Windows). Keep Mac Helper's Keychain role.
Rescue independently checks signed keeper artifacts (platform, generation,
digest) even when the keeper heartbeat looks healthy. On missed progress
deadline or newer generation, fence restarts, stop identified old keeper
and workers, recover abandoned ownership/selection journals, trial the
verified replacement and restore the last-good keeper on failure. Reject
downgrades and repeated failed digests; newer ones remain eligible. Rescue
uses the same two pins and frozen verification format; update keeper only
when its artifact changes. If rescue fails, extend existing signed installer
repair via reachable authenticated peer or desktop, automatically. No
guarantee without a working execution path, power, network, OS or disk;
retry when possible.

## Build and prove

Four sessions (4–6 days): extract keeper; rescue launchers;
stuck-box stop and rollback; rehearsal. Extend `rust-release.sh`, release
pipeline and `private-feed.sh` for signed keeper artifacts per target;
publish packs first. Retain signed bridge and legacy
migration checks. Old installs gain rescue through successful update or
authenticated installer repair, not retroactively.

Release gates on disposable Mac/Linux: released pre-0.8 (0.7.2), beta.1,
beta.57 upgrade/repair to rescue, preserving work and identity. Then sabotage
rescue-era releases: hang startup or ignore the update. No app, SSH or clicks; new version answers at the signed switch time
plus bounded transfer/trial. Check holder continuity, one writer, interrupted
swap, corrupt pack, failed trial, hung keeper, signed switch time, away
return, deliberate Stop and signing-key recovery. Remove resident-owned
feed/stage/switch timers and retries, duplicate Unix/native switch logic
after compatibility ends. No regular peer update transport.


## The local interface (Rust keeper)

The keeper stores the latest verified signed feed offer in
`run/keeper-feed.json` and uses its signed `switchAt`. Feed checking and
preparation/selection loops are independent so an unanswered feed cannot
block a cached, verified selection. The keeper records prolonged feed
unreachability, readiness and failures locally. Residents only read these
facts for status and ordinary computer announcements. No resident grants
permission to switch, requests a peer release, or clears a trial refusal.
The separate `kuvo-keeper` binary and the compatible `kuvo-box keep`
entrypoint share this code. Until launchers are replaced, old supervisors can
start the updater through `kuvo-box keep updates`.

## Rescue launch jobs

The keeper installs a per-user launch job on its first start and repairs the
job on later starts. Every five minutes (also at login on Mac and Windows,
and reboot on Linux), the job invokes the stable executable under
`rescue/`. It is seeded from the running Rust keeper, including the
compatibility `kuvo-box keep` entrypoint for upgrades whose pack doesn't
carry a standalone executable yet. Windows keeps the windowless native starter
beside it so periodic checks do not open a console. The original release can subsequently
disappear. Native installations contend for the resident keeper lock;
legacy Unix installations contend for the separate update lock. Neither
rescue path clears deliberate stop or restore markers. Cron is used on
Linux because existing portable installs already use it, including
non-systemd distributions. The uninstall startup cleanup removes the
rescue job along with the existing startup entries. A Mac rescue job never
unloads itself during definition repair; an ordinary keeper start retries it.

The rescue tick also recovers expired ownership leases as described below.

## Stuck boxes, rollback and keeper replacement

- **Forced stop.** The keeper asks its resident to stop, then after 10 seconds
  kills it with its process group (on Windows, its job), whether it started it
  or adopted it after a restart. A healthy resident stops within a few seconds;
  a hung one delays the switch by at most the grace. Holders and recoverable
  workers run in sessions of their own and live on for the next resident. A
  stop request that can't be written never prevents the kill. Shell-kept Unix
  installations keep `kuvo-start`'s own stop (TERM, 5 seconds, KILL).
- **One writer.** A resident claims `run/resident-epoch` with its generation as
  it starts, holding the resident lock (kept until its stop is written) and
  before it publishes itself. Every
  store write, replacement and removal in a resident checks the epoch first; a
  resident whose epoch was taken stops at once (a watch, with a 5-second poll).
  Other processes never claim one.
- **Abandoned records.** The new resident settles what a killed one left in
  `run`: stop requests and handovers naming a dead process, unfinished claims of
  the resident lock by a dead claimer, and drafts unfinished for a minute.
  Journals keep only complete lines already; selection and trial records stay
  the keeper's to finish.
- **Rollback.** A release that doesn't answer the authenticated health request
  within the two-minute trial is stopped (as above) and the previous one is
  selected again. Both the native keeper and the shell trial record it in
  `update.json` and the update log.
- **Keeper replacement.** Once a release is confirmed, the updater offers its
  keeper to the rescue job: the program its signed, checked file list names,
  byte for byte. It must answer `keep probe` where it's tried and again once in
  place; otherwise the last good keeper stays (or goes back) and its digest is
  never tried again. Never an older release's keeper (the first keeper's
  release is the baseline). Then updating is handed to it (`keep updates`); if
  it doesn't own updates within 30 seconds, the last good keeper goes back and
  the old updater carries on. The old one ends only once the new one has read
  and verified the feed by itself, and takes over again where the new one can't
  and it can. That's Mac and Linux; [Windows](#the-updater-replaces-itself-on-windows)
  can't replace a program that runs.

## The updater replaces itself on Windows

(`kuvo_keeper::own` and `kuvo_keeper::starter`)

    .kuvo-code\bin\Kuvo.exe          the starter: the sign-in task runs it, and the rescue task its copy
               bin\kuvo-box.exe      the updater the PC was set up with: always there
               updater\state.json    which updater runs, the one before it, and whether it's on trial
               updater\<sum>\        an updater, whole; nothing is replaced in there
               rescue\Kuvo.exe       the starter for the rescue task, replaced last

The starter knows no network and no signatures. It reads `state.json`, starts that
updater and goes back to the one before where it crashes.

**The order of a release:** everything is downloaded and checked, then the updater is
replaced, then the box, then the app's new version is put beside the old one. So a
release's own updater does the rest, and a bug in how updates are done is fixed by the
next release.

1. The new updater's files are copied out of the prepared release, checked against its
   signed list and probed. The starter is replaced if it's different. Then `state.json`
   names the new updater, in one write.
2. The starter starts it while the old one still runs. They hand the box over, which
   goes on.
3. It stays once it has read and verified the feed by itself and has run for two
   minutes. Only then is the rescue task's starter replaced.

**Going back.** Two crashes, and the starter starts the one before. After ten minutes
without a verified feed, the one before is asked (`keep judge`): only if that one can
read the feed is it the new one's fault, and not the network's. One from before this
can't be asked, so it's gone back to after an hour. Something in the way for a moment
(a file that's held, a box that's just starting) is no crash. An updater that was
gone back from isn't tried again, a newer one is, and the box and the app of that
release are updated all the same, by the old updater.

**A power cut** at any step leaves one updater that runs. Where the sign-in task's
starter is missing at that moment, the rescue task's starts it within five minutes.

**An updater from before this** can't replace itself. Its release's box does it, once it's
confirmed (`own::replace_the_old`).

Tests: `protocol/conformance/updater-itself.test.mjs`, which runs on every system.

## The installed app

On Windows and Linux the app is updated by the same updater (`kuvo_keeper::app`),
after the box. On a Mac it's Sparkle's, and a computer without the app does
nothing of this and downloads none of it.

| Program | What it does |
| --- | --- |
| The updater | Everything of an update: itself, the box, the app's versions, and going back |
| The box | Passes on what the updater says of the app (`run/app-update.json`) |
| The app | Says that it's open, shows Restart to Update, and keeps what's typed |
| The launcher | Opens the version that's named, or the one before where it crashes |

**Nothing of the box's waits for the app.** The app's part runs beside the
updater's others. A slow disk, a held lock or a broken app holds up only the app.
It's switched only once the box's release is confirmed, so an update never opens an
app newer than its box.

**The manifest** names the app per target, beside `packs`. It's optional, and
older readers pass it over:

    "apps": {"x86_64-pc-windows-gnullvm": {"url", "sha256", "size", "unpacked"}, …}

An entry that can't be read is as if there were none. A pack
(`scripts/app-pack.mjs`) holds plain files and nothing else: `kuvo.exe` and
`launcher.exe`, or `kuvo`, `launcher`, `kuvo.png` and `kuvo-install`. The box's
release, which a version carries for repairs, isn't in it: it's put together
from the box's own pack and manifest, and checked by the same code as one that
came with a setup. A stored pack that's damaged or gone is downloaded again.

**The steps**, noted in the app's folder (`update.json`) before each is done:

1. *Prepare.* As soon as the keeper has prepared a release, its app is
   downloaded (`~/.kuvo-code/updates/app`; a cut download goes on where it was)
   where the disk has room for the pack and what's in it. It's checked against
   the manifest, whose signature the updater checked itself, unpacked as
   `v_<new>.next`, and its program is asked its version there. That finds a
   missing library, which is named. Then it's renamed to `v_<new>`. What fails is
   tried again after a minute, then after twice as long each time, up to an
   hour. The tries are counted on disk, so an updater that starts again and again
   doesn't download again and again.
2. *Switch*, under `App::lock`: `previous`, then `current`. A computer that's
   several releases behind goes to the newest one at once. The app that's open
   goes on as the old version, and hears of the new one (`appCheck`).
3. *Open it.* The open app never restarts by itself. The new version opens once
   a person presses Restart to Update in the title bar (or Restart in Settings ›
   Updates), or the next time they open Kuvo. With the button the app comes back in
   its place with the same conversation. (`gpui/kuvo/src/{restart,reopen}.rs`)
4. *Prove it.* The app writes that it's open to a file in its own folder (`open`)
   once its window is drawn, or ten seconds after it opened where nothing asks it
   to draw: the screen is locked, or another window covers it. One that waits for its
   computer's Kuvo says it after a minute. The updater reads it
   there, so a box that's restarting or broken is no matter. Then the new version
   stays, the launcher is replaced if it changed, and the old version's folder goes
   once nothing in it is open. Two openings that crash, or one that's open for two
   minutes (sleep not counted) without saying so, and the app goes back to the
   version before. Closing it early, never opening it, or opening it without a screen
   proves nothing either way. Where no updater runs, the launcher opens the version
   before after two crashes.

**What's typed stays** in a conversation, a new one, a side chat and a group chat:
`unsent.json` in the app's own folder, on every system, the Mac too. So does a message
that was sent and that its computer doesn't have yet. It's written as it changes, so
it's there after Restart, after closing Kuvo, after a crash and after going back
(`gpui/kuvo/src/unsent.rs`). Other fields aren't kept: Restart asks first where
something typed there would be lost, and closing doesn't. An app reads of its own files
what it knows and passes over the rest, so an older one opens with what a newer one
saved.

**Going back is the app's alone.** The box keeps its new release, and agents'
turns go on. The version that didn't open isn't taken again. A newer one is.
The app says so once, in a small card, and Settings › Updates says it too. An older version somebody installed by
hand stays until there's a release newer than the one they left.

**A power cut** at any step leaves one whole version that opens, as `current` is
replaced in one rename. The next start of the updater reads `update.json` and
finishes the step or undoes it.

Tests: `protocol/conformance/app-updates.test.mjs` (the real keeper, box and app
folder, with a stand-in for the app's own program) and `gpui/kuvo/tests/restarts.rs`.

## Rehearsal notes and the transition boundary

### Release gate procedure

Run the Cargo workspace test check and keeper tests in the shared Rust box
lane first, building the test resident and the independent keeper in the same
target directory. Use disposable homes and a local test-key-signed feed for
every scenario; no production signing key or user scheduler is involved.
The conformance harness stands in for the OS launcher on the Mac, not for
the release installer, feed check, pack verification, or selection/trial.

| Rehearsal | Evidence required |
| --- | --- |
| 0.7.2 → beta.49 → candidate | Restore the tagged release's home and executable. The initial app repair installs the stored signed bridge; measure repair separately. Start the installed bridge under the launcher fixture, create saved work and a held turn, then publish the test feed. No check-now, select, repair, or stop request between publication and confirmation. Compare setup identity, Work Queue, bot/session records, original conversation files, held-turn transcript, and candidate health. |
| beta.1 → beta.49 → candidate | Same two transitions and assertions. A direct native offer to beta.1 must be refused without damaging its data. |
| The release people run now → candidate | Start the real released predecessor and its keeper, let its automatic check receive the signed offer, and wait for its trial verdict. Verify the same holder and child PIDs and a pending question, finish the turn once after confirmation, and read identity, numbered work and bots from the new resident. |
| Hung resident / keeper / staging owner | A due signed offer selects the candidate despite a resident ignoring TERM. Suspend the actual keeper, advance only the scratch lease and release clocks, invoke the scheduled rescue entry and require selection/confirmation within the trial limit. Process tests hold the original kernel staging and selection locks, including the pre-lease predecessor, and require the stop grace before a successor can acquire them. |
| Large older Work Queue | Run the beta.56 fixture (old Outputs index) with beta.57 as a baseline, then with the candidate, requiring both held agents and migrated data to read. Measure confirmation and identify any startup timeout before attributing it to the queue. |
| Failed health trial | A signed candidate passing self-test but never answering health must roll back by itself, report from/to versions and failure, and keep the same digest refused on the next check. |

The old holders speak a different protocol at the TypeScript-to-Rust boundary:
that one migration settles the old process rather than adopting it. The bridge
rehearsals keep the conversation and its actual held-turn transcript; the
beta.57 rehearsal requires literal process continuity. Measure from the
publication of the signed offer to confirmed health, not from an intervention
and not merely to creation of the staging directory. The bridge's shipped
first automatic feed check runs after about a minute.

Run the cases in `protocol/conformance/updates.test.mjs` named in the table,
plus the signed-feed rejection, switch timing, mixed-version, changed engine
plugin, update status, feed isolation and released installer admission cases.
Supply the executable of the release people run now and beta.56's through
`KUVO_CONFORMANCE_PREVIOUS_BOX_BIN` and `KUVO_CONFORMANCE_BETA56_BOX_BIN`,
the stored beta.49 archive folder through `KUVO_CONFORMANCE_BRIDGE`, and
the matching real engine through `KUVO_CONFORMANCE_OPENCODE`. Set
`KUVO_BOX_BIN` and `KUVO_CONFORMANCE_KEEPER_BIN` to this build's test binaries.
The legacy fixture uses the stored archive unmodified and verifies its
signature and pack digest before repair; its fixed feed/public anchor is
redirected only in the isolated runtime preload to the test feed and key.

### Observations

- Candidate Mac rehearsals: released beta.57 confirmed in 7.8 seconds with
  the same holder and child, the pending question answered once afterwards,
  and its saved queue, bot and setup data intact. A resident ignoring stop
  switched in 11.5 seconds from its signed deadline; a suspended keeper's
  expired lease was reclaimed and its replacement confirmed in 11.3 seconds
  from the rescue tick. The failed-health trial returned to the healthy old
  version in 121.4 seconds, reported the rollback and refused the repeated
  digest. The large queue confirmed in 9.2 seconds. The released Mac app
  install moved the 0.7.2 home in 100.9 seconds, relaunched its Helper in 1.1
  seconds and answered in another 1.6 seconds; authenticated released-machine
  repair answered in 22.6 seconds. These times include the debug candidate's
  large executable and local disposable test media, not production downloads.
  The final bridge rehearsals also passed: 0.7.2 app repair took 8.1 seconds,
  then its bridge confirmed the candidate unattended in 71.9 seconds; beta.1
  took 9.2 and 75.1 seconds respectively. Both retained the old conversation
  and its actual held-turn transcript, Work Queue and bot data; the old
  incompatible holder and child processes were confirmed gone. Beta.1's
  direct native offer was refused in 0.7 seconds without changing its data.

- Released 0.7.2 has no autonomous signed-release updater in its shipped
  link. Beta.1 has the old updater, with a test-only command-line feed/key,
  but no independent keeper; its released updater also waits for busy
  conversations. Neither can be made to read a new test feed and schedule
  merely by publishing a native manifest. The stored beta.49 bridge is
  the intermediate signed release, installed during the initial authenticated
  repair. After that the bridge's own release check and shell keeper switch
  without an app request. In the stored-release beta.59 baseline, the
  0.7.2 repair took 9.7 seconds and its unattended bridge-to-Rust transition
  68.0 seconds; beta.1 took 8.8 and 69.7 seconds respectively. Both exercised
  a held bridge conversation and verified its transcript after the switch. The local Mac
  fixtures exercise the app's installer move; the separate machine fixtures
  exercise authenticated identity admission. The released
  beta.59 installer passed both migration fixtures: the moved 0.7.2 home
  answered in 22.2 seconds for migration plus 1.1 seconds for keeper
  health, and beta.1 in 15.8 plus 2.0 seconds. The test also repaired
  their released-machine homes (5.2 and 17.8 seconds respectively). A stuck computer
  from before rescue (including beta.57) still needs a reachable authenticated
  repair path or a functioning old updater for that first migration.
  Beta.1's released updater refuses a direct native pack; use the signed bridge.
  A real bridge can leave a terminal legacy holder record even after its
  process has exited; the Rust reader now recognises it only after the holder
  PID is gone, retains its final journal, and keeps live or unknown records
  fenced from retention.
  The recovery job now checks local ownership leases. The same kernel-held
  keeper, updater, selection and staging locks remain for older readers; each new
  owner records its process start identity, executable and an updated heartbeat
  using awake monotonic time, not the wall clock or time spent asleep. An expired
  live lease permits a stop with the same 10-second
  grace, after checking the exact process, then acquisition of the existing
  kernel lock (never unlinking it under a live owner). The staging lease
  renews while expanding and verifying a pack. A predecessor without a lease
  is observed only when a verified release is due and the process holding
  the original lock can be identified. This requires the original lock file
  and an observable descriptor; an unknown writer is never killed. Legacy
  owners have no heartbeat or acquisition generation; the observation is a
  deadline for the verified holder when a signed release is due, rather than
  proof that the same acquisition has lasted continuously. Modern owners do
  record each acquisition and provide a heartbeat. Identifying a pre-lease
  kernel lock holder from its descriptors is implemented on Mac and Linux;
  the native Windows lease knows its owner directly, but cannot infer an
  unmarked predecessor's descriptor ownership.
  Recovery is independent of the resident, and deliberate stops still win.
  Live-owner leases expire after 60 seconds without progress; the scheduled
  rescue entry runs every five minutes, so its detection delay is separate
  from the subsequent resident trial. An active updater observes a blocked
  staging lock without waiting for that scheduler tick.
- The real predecessor for the long Outputs/large Work Queue scenario is
  beta.56: the fixture seeds that version's non-strict Outputs index. A
  beta.57 resident opening those records for the first time has to replay the
  index journal. In a run using the stored beta.56 and beta.57 executables,
  beta.56 answered and held both agents; beta.57 spent the full 120-second
  trial rebuilding the index and rolled back (129 seconds for the scenario).
  A process sample during the trial showed a busy main thread performing
  database reads and writes, not waiting on queue mail. The shipped beta.57
  implementation folds every entry into the growing JSON history; the
  quadratic replay is already fixed on main (253cf1df3). With the stored
  beta.59 executable and the same beta.56 fixture, the full scenario passed
  in 26 seconds, with the new resident confirmed in 13.5 seconds. The test
  now asks explicitly for beta.56 so it cannot misidentify the first
  executable as an older reader that would have accepted that index.
- Windows keeper replacement is not yet implemented. The windowless
  starter owns the keeper job and waits for its exit. The minimal extension
  is a durable, verified next-keeper record outside the selected release;
  the starter waits for the old job to finish, selects the staged executable
  by digest, launches it in a new job, and waits for the updater ownership
  record with a deadline before confirming the new choice. The starter
  must be able to recover this transaction after its own interruption,
  restore the last good executable on failure and preserve deliberate Stop.
  A rename by the still-running keeper, or a child launched from its job,
  cannot reliably do this. Native Windows process-level rehearsals of these
  cases are required before enabling it.
- Rental wake-up still asks for a check and observes keeper preparation/trial
  as busy. The prior resident-only rental admission barrier cannot guard an
  independent keeper directly. System updates are not user workloads; they
  must remain possible independently of whether the resident is answering.
  The broker's process/sleep accounting needs a separate review for
  transitional standalone updaters.
- A beta's feed not found means no newer beta: the keeper doesn't fall back
  to the stable feed (a 404 is quietly "nothing newer", and the stable feed
  never had a newer beta). Each beta, and each stable release, refreshes
  the `beta` tag's signed `boxes.json` after all its packs are reachable.
  Keepers before this one read `latest/download/boxes-beta.json`, then
  `latest/download/boxes.json`: the first beta on the tag reaches them only
  if the newest full release also carries a `boxes-beta.json` naming that
  beta (never put a beta in its `boxes.json`, which every stable computer
  reads). Released programs still name the repository's old name
  (kuvo-code), reached by GitHub's redirect: never reuse that name.
