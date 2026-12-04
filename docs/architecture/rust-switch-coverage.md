# The switch from the TypeScript beta: coverage (9.1)

Row 9.1 is the one switch each computer makes from the TypeScript beta to the Rust box
([rust-box.md §4](rust-box.md#4-switch-over)). The fleet path that carries it (prepare
everywhere, switch together, catch up after being away) is row 7.2's
([updates coverage](rust-updates-coverage.md)). This row adds the one computer's switch, its
cut-short points, the link writer handoff and the release packaging. Cases are in
[`switch.test.mjs`](../../protocol/conformance/switch.test.mjs) (area `switch`), the
[move](../../protocol/conformance/rehome.test.mjs) and the
[backup tests](../../box/crates/kuvo_setup/tests/backups.rs).

## The switch on one computer

The staged release's shell keeper runs it (`kuvo-start stop --switch`, called by the beta's
updater):

1. `kuvo-box preserve-before-rust --check`: the Rust box can open the home as it lies. Its
   layout is committed at 23 and its setup, if any, is checkpointed. Otherwise nothing is
   stopped, `run/previous` goes, and the update tries again later. The beta converts its setup on
   its next lease, so no uncheckpointed primary-label state (`fromPrimary`, `primary`,
   `primaryAt`) reaches a Rust resident.
2. `kuvo-box preserve-before-rust --prepare` copies the home while the beta still answers
   (`backups/.before-rust-stage-prepared`): a Mac clones it a folder at a time, elsewhere it's a
   byte copy. Kuvo's temporary files and caches (`tmp`, `cache`) are left out. First it checks
   the disk has room (the bytes of a byte copy, a block per entry of a clone, and 5% or 1 GB to
   spare): without it, it says how much to free and stops, with nothing stopped, and the
   update tries again. A try cut short keeps a finished prepared copy, and the next carries on
   from it. The beta's updater gives the whole switch up to six hours (`update.ts`,
   `SWITCH_MOST`), a limit for a keeper that never comes back rather than one the copy runs into.
3. The beta's workers and holders stop (7.2's `switch_workers` and `halt_held`).
4. `kuvo-box preserve-before-rust` checks again, brings the prepared copy up to date, then
   publishes `backups/before-rust`. Only what changed since the prepared copy began is copied
   again: a file whose inode change time is older than that start, with the same size and
   modification time, is the bytes the copy holds. The copy is flushed with one `syncfs` on
   Linux; on a Mac each entry the round wrote is handed to the disk (`fsync`, several at once)
   and the disk's cache emptied once (`F_FULLFSYNC`), rather than emptied for every file. A
   published copy is kept on every retry. A copy cut short leaves only its stage folder, which
   the next attempt removes or carries on from. If this step, or any after the beta's workers
   began stopping (a signal too), fails, the keeper starts the beta again (`switch_failed`) and
   the update tries again by itself after 15 minutes.
5. `bin` names the Rust release.
6. The beta's requests still running (an SSH request it took before step 5, its whole box in
   that process) end by their own PIDs before the Rust box starts, so one box writes
   `run/link.json` and the setup's signed state at a time. After step 5 that bundle path is the
   Rust pack's delegate, so a process found then began before the switch. The keeper skips its
   own ancestors, including the beta's updater that called it.
7. The Rust box's first start reads the home in place. A coding agent's turn that was running
   is closed the first time the conversation is read, as "Kuvo Code restarted, and it stopped
   with it" (`outcome: interrupted`, `reason: restart`), once. No holder of the beta's is taken
   up. The beta's `run/continue-after-update.json` (its own "continue" after an update) isn't
   read: the turn isn't continued.

| Case | Rust | TypeScript |
|---|---|---|
| The current-beta golden home, run by the reference box (resident and bridge) with a Grok turn held, switched as the keeper does, keeps every conversation listed under its name, OpenCode's history included. Work Queue items and numbers, bots, groups, projects, personalities, setup and vault items match the beta's answers, and every agent conversation reads. The turn ends once, and stays ended once after another restart. | `switch` | Reference only: the switch is Rust's first start. |
| A first start killed before it answered anything, then started again. | `switch` | — |
| `stop --switch` ends this home's earlier beta request and leaves another home's and its own caller running. The copy keeps the beta's `bin` selection and work. | `switch` | — |
| A setup the beta hasn't converted, or a layout step under way: the keeper exits 1 having stopped nothing, made no copy and selected nothing. | `switch`, `backups.rs` | — |
| The copy is complete before publication and unchanged on retry. A stale stage is removed. | `backups.rs` | — |
| The copy made while the beta runs (a Mac's too) is carried on by a second try, and finished with the beta stopped with only what changed (a same-size write in place, a removal, a new file, a changed link, a file made a folder): the copy is the home exactly but its `tmp` and `cache`, and an unchanged file isn't copied again. Once published, nothing is prepared again. | `backups.rs` (Mac, WSL) | — |
| A disk without room: the copy says how much to free, copies nothing; the keeper stops nothing and stays on the beta. | `backups.rs`, `switch` | — |
| The copy fails with the beta stopped: the keeper starts the beta again, leaves `bin` on it and lets go of its lock. | `switch` | — |
| A home of 1.1 million small files: only what changed is copied with the beta stopped, and the seconds are printed (below). | `backups.rs` (ignored; run by hand) | — |
| The 0.7.2 and beta.1 Mac move leaves the earlier app's `tmp` and `cache` behind. | `mac_stage.rs` | — |
| A beta.1 Mac whose move of a conversation away from it had switched: the move retires the original through the staged pinned engine, after the move's row-count check. The conversation is listed once, where it went. The earlier app's folder keeps the original. | `rehome` (stand-in and pinned engine) | Skipped: its move left the original listed. |
| The fleet: a returning beta catches up, the deployed beta.48 takes the bridge first, mixed computers keep work placement right during the window. | 7.2: U10, U18, U19, U68, U70, U71. Rerun on this branch: `updates` returning-beta and shell-keeper cases pass. | — |

The copy, measured under WSL on a synthetic 3.1 GB home of 129,130 entries (engines, a 1.2 GB
database, agents' installs, three worktrees, 5,000 conversations, attachments, a browser profile;
warm cache): the copy made whole with the beta stopped took 203.6 s, nearly all of it flushing
each file in turn, and longer than the updater's 120 s. Now 5.6 s while the beta still answers,
then 1.3 s with it stopped, after it changed its database, its log and 100 conversations.
`cp -a` and `sync` of the same home took 4.9 s.

On this Mac (APFS, debug build), a home of 1.1 million small files in 1,100 folders: the copy
made while the beta still answers took 136 s (folders cloned whole, every entry flushed, 8 at
once); with the beta stopped, after 100 new conversations and a changed file, 11.8 s, walking 8
folders at once (53.5 s one folder at a time). Before, a Mac cloned the whole home only once the
beta had stopped and emptied the disk's cache for every file: about 450 µs a file, 15 minutes or
more for the Mini's 2.6 million. Undo's snapshot stores were most of those files; they are now
packed and those of folders that have gone removed, so a real home has far fewer.

Every conversation was listed about 250 ms after the first start answered. The Rust box reads
OpenCode's history from its database as the list first fills, without starting OpenCode.

## Release packaging

The Windows pack carries `bin/kuvo-starter.exe`: scripts/rust-release.sh builds it, and
`box-release.sh`, the pack writer, the release signer and the keeper's staging and repair checks
all require it, as they require `libunwind.dll`. The keeper's checks are one list of programs per
platform (`staging::PROGRAMS`). Other packs: the Rust box reads from `bin/` only files every pack
carries (`kuvo-start`, `kuvo-wake`, `kuvo-npx`, the catalogs, `bot-words.json`, `box-version`
and the plugin). The Cursor worker and the browser's page scripts are built into `kuvo-box`.

## The update gate

`sandbox.needsYou`, `sandbox.opens`, `sandbox.report` and `sandbox.words` are out of
`gate-required.txt` (PROTOCOL.md, "The update gate"). With the route audit's names ported
(`git.status`, `names.titles`, `sessions.mentions`, `work.subagents`), a Rust computer reports
`open`, as a machine and as a Mac. A TypeScript beta judges a Rust peer's row with its own
built-in list, which still requires the sandbox's names, so during the switch window it shows that
row as behind. This is display only, ends when the beta switches, and its code is frozen.

## Not proven here

- Live two-computer TypeScript and Rust checks: not built, by the user's decision (11-23).
  Mixed-window behaviour is 7.2's fleet cases.
- The real user's computers: row 9.3's rehearsal.
- Native Windows never ran the TypeScript beta, so the switch cases skip there. Its packaging
  runs in the Windows update cases.
- `updates` "a differing engine finishes its turn…" and "…restores waiting work…" fail at
  `updates.test.mjs:2444` on every platform: known before this row, row 4.7's engine removal.
- Seen once: `kuvo_move` `mac_stage::saved_sign_ins_remove_only_the_password_verified_in_the_vault`
  hit `EAGAIN` in its helper thread while other lanes were busy. It passed on the rerun.
- Seen once (11-27): `compat` "the current TypeScript beta's durable records survive opening at
  layout 23" failed once in a full area run on a loaded Mac (8.4 s, against 3.3 s alone). It passed
  alone and in the area's rerun.
