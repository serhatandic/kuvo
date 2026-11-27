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
2. The beta's workers and holders stop (7.2's `switch_workers` and `halt_held`).
3. `kuvo-box preserve-before-rust` checks again, then publishes `backups/before-rust`. A
   published copy is kept on every retry. A copy cut short leaves only its stage folder, which
   the next attempt removes.
4. `bin` names the Rust release.
5. The beta's requests still running (an SSH request it took before step 4, its whole box in
   that process) end by their own PIDs before the Rust box starts, so one box writes
   `run/link.json` and the setup's signed state at a time. After step 4 that bundle path is the
   Rust pack's delegate, so a process found then began before the switch. The keeper skips its
   own ancestors, including the beta's updater that called it.
6. The Rust box's first start reads the home in place. A coding agent's turn that was running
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
| A beta.1 Mac whose move of a conversation away from it had switched: the move retires the original through the staged pinned engine, after the move's row-count check. The conversation is listed once, where it went. The earlier app's folder keeps the original. | `rehome` (stand-in and pinned engine) | Skipped: its move left the original listed. |
| The fleet: a returning beta catches up, the deployed beta.48 takes the bridge first, mixed computers keep work placement right during the window. | 7.2: U10, U18, U19, U68, U70, U71. Rerun on this branch: `updates` returning-beta and shell-keeper cases pass. | — |

Every conversation was listed about 250 ms after the first start answered. The Rust box reads
OpenCode's history from its database as the list first fills, without starting OpenCode.

## Release packaging

The Windows pack carries `bin/kuvo-starter.exe`: the release workflow builds it, and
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
