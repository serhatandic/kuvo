# 5.3 — group chats

The groups routes and the per-group runner are wired into the resident.
The remote seats and work handoff are on its relay, not a client. The proof
below distinguishes production-path conformance from reference tests that
were not independently replayed (and records the remaining gaps).

| Rust | TypeScript |
|---|---|
| `groups::store` | `groups/store.ts`: typed group, message, meeting, task and turn records; restore review receipts, retraction, trash |
| `groups::clock` | `groups/time.ts`: plan and repeat on your clock; reuses the wake-up calendar |
| `groups::rules` | `groups/rules.ts`: passes, quotes, mentions, turns, guest words, chat budgets, wrap-up parts, dependency rings, seat words and rules, transcript answers |
| `groups::changes`, `groups::view`, `groups::routes` | `groups/link.ts`, `groups/routes.ts`: make/edit validation, list/chat projection, HTTP and NDJSON |
| `groups::settings`, `Bots::group_settings` | `areas/group-settings.ts`: the computer's words and held-back rules; the separate client clock |
| `groups::discussion`, `groups::runner` | `groups/runner.ts`: per-chat discussion, passes, guests, limits, cancellation, work and meeting timers |
| `groups::named` | `groups/named.ts` and `areas/mentions.ts`: name blocks and group-member-first suggestions |
| `groups::voice` | replaces `groups/seat.ts` (#5242): a group's message goes to the bot's own conversation, as a card titled with the group, and its answer there is posted; work through the same queue. No separate seats, read-only rules or declined asks |
| `groups::peer`, `kuvo_peers::parts` | `groups/peer.ts`, `groups/post.ts`, `link/peers/seats.ts`: authenticated turn mail, multipart, deduplication and durable work, report, drop and memory letters |
| `groups::memory`, `groups::news` | `runner.ts` recaps/transcripts, `notices/news.ts` group notice words |

## Cases

| TypeScript test file and scenarios | Rust / outstanding |
|---|---|
| `test/agents/groups.test.ts`, `groups-rules.json`, `box-vectors.json` | `groups::rules::tests::existing_discussion_vectors` (all shared rules), `groups::clock::tests::existing_meeting_vectors` |
| `groups-link.test.ts` 86–117, 174–222, 340 | `view::tests::a_chat_as_clients_read_it`, `changes::tests::make_and_edit_validates_the_whole_change`; `groups.test.mjs` binary create, dedupe, read, mention, invalid edit, slash text, seats, undo and delete |
| `groups-link.test.ts` 127–164, 241–320, 346 | binary group and list NDJSON, edit and message events, peer joinable list and memory; finer activity/held-title interleavings not separately replayed (the reference drives a fake split bridge's list events) |
| `groups-kept.test.ts`; `bridge-tests/groups.test.js` 58, 103, 121, 140 | Saved split-bridge list fallback, retries while bridge down and separate bridge directory catch-up no longer apply to the single resident. Name resolution uses the combined catalog. |
| `groups-box.test.ts` 80–130, `group-mentions.test.ts` | `named::tests::members_rank_first_and_are_not_named_again`; binary mention route and shared named-block rules vectors. The old link-to-bridge owner/name-block mock cases were not separately replayed; the resident resolves its own combined catalog. |
| `groups-box.test.ts` 143–201 | trash in `store::tests::review_and_undo_are_kept`, group notices projection, bot cleanup callback, binary delete and migrated-memory catch-up (known bot forgets, unknown waits); bot deletion uses the shared `bots::edit::finish_deletes` and group cleanup callback. The interrupted cleanup and activity microstates were not separately fault-injected. |
| `groups-runner.test.ts` 87–136, 836 | All seats use the native agent path; old engine-only account/model fallback scenarios (87–136) have no engine-seat equivalent. `groups-live.test.mjs` actual Claude/Codex group proof; native signed-out note (836) has a binary case against both implementations. |
| `groups-runner.test.ts` 147–315, 339–442, 565–584, 896–913, 975, 1068–1092 | discussion order, pass and guest/mention rules in vectors, runner scenario, `steering_is_kept_before_stop_and_a_cancelled_seat_never_posts_words`, binary read-only seats, undo/delete and agreed work. The guest-while-running, limit/Keep Going and precise activity interleavings were not independently replayed: the reference drives mock engine rows; Rust covers the discussion decision and native line rather than that engine seam. |
| `groups-runner.test.ts` 472–506, 928–954, 1003, 1109 | meeting vectors, `clock::after_meeting`, work follows the normal bot queue, binary saved-peer-work recovery; the held-work case uses the stopped native line (shared session stop/resume conformance), not a separate engine-seat harness. |
| `groups-runner.test.ts` 526–549, 611–655, 681–816 | `store::tests::review_and_undo_are_kept`, `runner::tests::a_saved_turn_is_followed_on_restart_without_repeating_its_prompt`, binary held import/duplicate/activate/hold/unreadable transcript after restart/guarded release/seat remains. TS sync-hook injection is not available across the binary; common Rust durable writes are reused. Public group move transport follows the shared 4.6 driver. The separate bridge update fence is obsolete; Rust-to-Rust holder adoption still applies. |
| `groups-runner.test.ts` 853–881, 1126; `groups-box.test.ts` 201 | `memory` unit test, peer remember/forget and migrated-memory binary cases; bot cleanup callback and existing bots-left recovery entry point. The interrupted bot cleanup case was not independently fault-injected. |
| `group-settings.test.ts` 75–120, `time-zone.test.ts` 138 | `settings::tests::the_computer_owns_rules_and_the_client_owns_only_its_clock`, `unavailable_settings_retain_the_last_complete_set_and_first_use_defaults`, meeting vectors; the reference split-bridge clock delivery is replaced by one shared box clock. Both boxes apply changed seat permissions at the next turn (TS clears its checked-seat cache; Rust recomputes the rules before every turn). Other time-zone scenarios belong to the setup clock. |
| `groups-peers.test.ts` 310–537, 865–968, 1025–1056 | peer turn protocol, signed-sender check, ownership check, turn retry, result journal, old-seat cleanup, size limit, new-seat and steering code. Binary two-resident remote seat and drop, and the old-peer sit-out note (516), proved. The individual lost/duplicate/stale/outage/remote-move injections are not repeated (the reference drives an in-process fake postal service, not the resident relay). |
| `groups-peers.test.ts` 558–633, 751–851, 999–1011 | binary remote agreed-work/report case proves handoff to bot’s own conversation and kept peer-work result; the peer-restart case follows an accepted native prompt without the group host and fails an unadmitted part. The fake-clock two-day and in-flight owner-change cases have gaps below. |
| `groups-peers.test.ts` 650–721 | memory unit scenario and binary peer transcript/forget; monotonic memory and multipart code. Exact 1.5-second leading/trailing activity pace: `peer::activity_tests::a_busy_seat_sends_the_latest_activity_at_most_every_1500_ms`, and the reference's corresponding fake-clock test. Long/late memory mail not individually replayed. |
| `bridge-tests/seats.test.js`, `mac-peers.test.js` 320, 395 | shared seat envelope/parts and real authenticated two-box relay; `parts::tests::durable_seat_mail_keeps_its_sender_and_letter_on_every_part`; separate split-bridge follow on reconnect obsolete. Long-duration give-up is listed below. |
| Work Queue seat case 30, deleted bots' `run/bots-left.json`, group notices | binary group seat adds a queue item but does not start work; refuses send_message and start_session with the reference words. Native tool caller ownership check, bot deletion hook and `news::tests::news_opens_the_group`; interrupted bots-left cleanup has no separate fault-injection case. |

## Bots answer in their own conversations (#5242, #5243)

The reference made each bot a separate read-only seat per group, started from the model kept in
`bot.json` and told only the bot's job and memory path. A seat knew nothing of what the bot had
agreed or promised in its own chat, and a model kept from before (an OpenCode Copilot id) failed the
turn while the chat showed another. The Rust box no longer makes seats:

- A turn is a message to the bot's own conversation (`voice::Voices::tell`), framed with the
  group's name, who's in it and how to answer (`rules::told`); its card shows the new lines. Its
  answer is that turn's words (`Voices::follow`, reading only the rows after the message). One
  context, one model: the conversation's own.
- A bot busy with its own task answers after it; the chat says `busy` meanwhile, and Stop takes the
  message back from its line. A message sent while a bot answers is heard on its next turn (no
  steering into the bot's own turn).
- A bot first told a chat (or that had a seat before) is told what was said, within 32 KB.
- Seats from before are retired on each bot's next turn, from a group's delete or a member leaving,
  and from an older owner's drop mail. `seats`, `seatBoxes` and `agentSeats` stay in the record for
  earlier releases; a seat's saved turn is let go on restart.
- Computers advertise `groups.own`; a bot on a computer without it sits out with "needs an update".
  Turns from an older owner are still answered, in the bot's own conversation.
- The frozen TypeScript box keeps seats: its seat-only cases are skipped on Rust, and the
  own-conversation cases on the reference.

Proof: `groups.test.mjs` on two computers, each failing on the earlier box: "a bot on another
computer answers its group from its own conversation, with what only that conversation knows",
"a bot whose kept model is gone answers its group on its conversation's model", "a bot busy with
its own task shows busy in its group, and Stop takes the group's message back"; runner scenarios
in `runner::tests`.

## Decisions

- No recurring group task on a computer without a group. Each chat owns its
  timer/turn task; memory follows changes only while there are local chats.
  A remote seat or a durable letter already owed is work in its own right and
  runs only while that work exists. The passive relay callback uses the
  resident's existing connection, not a second connection or idle poller.
- No Autopilot or Plan mode; slash text is ordinary chat text.
- Seats run on the coding agents path, including OpenCode, not the engine.
- Optional fields absent on the wire, even if read as null from an earlier file.
- Store uses common durable private writes and preserves unknown record fields;
  it does not mistake an unreadable transcript for an empty conversation.
- Meeting calculations use the shared wake-up clock, not a second calendar implementation.
- On a machine that has not established its settings, the first seat uses the reference baseline rules; malformed later reads cannot replace saved settings. Auto is held as Ask First while Auto and the sandbox are postponed past 0.8, as decided in [5.1 approval coverage](rust-work-coverage.md).

## Mac checkpoint proof

- Targeted group components: 15/15, including shared rule/calendar vectors,
  strict setting retention, memory, turn recovery and steering/stop.
- Through binary on both TypeScript and Rust: 6/6. Local discussion and
  streams, remote seat/recap and drop/forget, Work Queue seat restrictions,
  local group move lifecycle and corrupt-transcript fence, migrated memory,
  remote work handoff and report. Same implementations on the two computers;
  no TypeScript-beta↔Rust interop.
- Live Rust: actual Claude Code (Haiku) and Codex (GPT-6-Luna) each answered
  one group's message, 1/1; independent temporary account, copied sign-ins
  unchanged and temporary homes removed.
- Differential: all six read/edit/undo answers agree, as do the durable group
  record, messages, bot group transcript files and group recap instructions.
  The only group-field difference is `groups/settings.json.askFirst`: Rust
  holds Auto as Ask First until 6.1 (the earlier approval decision), TS Auto
  does not. The whole-home comparison is not claimed identical: 216 reported
  differences, including 109 in the already separately ported agent usage
  database/cache; independently initialized setup keys, signed checkpoint and
  name (`run/link.json`, `setup-card`, `setup-checkpoints`, `socket.key`);
  differing artifacts startup database/cache and route/list/notice/queue
  runtime bookkeeping; and ordinary bot/session startup timing, empty inbox,
  approval and instruction bookkeeping (`job`, `told`, `directory`, `timezone`,
  `kuvo.bot`, session `time.activity`, `formatVersion`, `metadata`, permissions).
  Those are startup/previous-area differences, not changes to the group
  conversation or its durable group memories; they are not suppressed by a
  normalization.
- Workspace check clean; Rust `engine-sessions` 54/54 and `agents` 12/12.
  Linux, WSL and native Windows, and public group move transport, remain
  for the full row.

## Moving a group to another computer

The shared move driver now has a group port beside its chat/bot ports. The
group actor owns the held record; the move journal owns the copy, checked
bundle, ownership switch, activation and guarded release. A group brings its
messages, meeting and forwarded decisions, but not its bots' seat
conversations. Its Work Queue items stay on the main computer, which keeps
the Work Queue (#5340); a move from an older computer that still carries them
is refused, so it keeps them until it updates.

The public binary case moves a group with two remote seats and a queue item
to the seats' computer, checks its transcript and that the item is still
listed there (kept on the main), and continues the discussion. TypeScript passes this common case (seven group cases passed on the merged tree, plus the separately run signed-out note case). Its continuity subcase is
skipped with reason: TypeScript does not rebase relative `seatBoxes` on
import. On the first subsequent turn both old seat transcripts were left
on the destination and two new seat sessions were made, each with only
its new user/assistant turn. The lead approved fixing this reference bug
in Rust: relative seat locations are rebased from the old host to the new
host, keeping the original private conversation and context instead.

A second reference bug was confirmed in the same binary case: after the
move, the bot's folder had both the old host's peer transcript and the
new local transcript, and its own instruction had two recaps of Team.
The source now sends only the old host's peer-memory forget at retirement,
not on rollback; the seat's conversation is never removed by this action.
The TypeScript recap-continuity subcase is skipped with that reason.

The case also caught a Rust regression before any move: a newly launched
remote turn received the same user message as both its initial prompt and
a steer. A steer is now delivered only to a turn that already existed
when the user sent the message; the binary asserts one private turn per
seat before the move.

Mac proof of this checkpoint: Rust groups 10/10 including the two continuity
subcases and signed-out note; engine-sessions 54/54, agents holder 12/12.
The same shared driver passed the three targeted native chat/bot move
scenarios (Codex, Claude, bot workspace). Group unit tests 15/15 and
durable multipart seat mail 1/1.

The peer-work restart case also passes both boxes: the computer hosting the
bot completes a saved report from its own conversation while the group host
is away, and fails a saved part that never reached the bot. No new model
prompt is sent. On the merged Mac tree, workspace check is clean, Rust
groups 11/11, engine-sessions 54/54, holder/agents 12/12, native move cases
3/3; TS common groups 9/9 plus the two explicit continuity skips.

## Platform proof

Cross-built from `d29176f91` (the tree of local main `84217cd5d`):

| Platform | Rust groups | TypeScript groups |
|---|---:|---:|
| Mac (prior to the last three parity fixes) | 11 pass, 0 fail, 0 skip | 9 pass, 0 fail, 2 reference-bug skips |
| Native Windows | 11 pass, 0 fail, 0 skip | Not run (reference bridge is Unix) |
| WSL2, static musl | 11 pass, 0 fail, 0 skip | Not run; Mac reference proof above |
| Linux on lokum, static musl | 11 pass, 0 fail, 0 skip | Not run; Mac reference proof above |

Windows and WSL used the PC lane; lokum used the capped container lane
(1 CPU, 1 GiB). All exited zero and the temporary runs and cross targets
were removed. The final differential on Mac again agrees on all six route
answers and the group record, transcript, recap instructions and files.
The same `groups/settings.json.askFirst` difference remains. There are 221
whole-home differences (previously 216); the additional paths are prior-area
startup/lock, agent metadata/permissions, SQLite sidecars, list sequence,
notice and queue-scan bookkeeping, artifact paths and independently made
setup IDs, not group data differences.

After the platform runs, the branch merged main `2670b6841` (row 2.3,
OpenCode's own server and the Codex model-list fix). Three final normal-use
parity cases were added, proved on Mac; cross-platform reruns of these were
not required by the lead:

- Kept group members on an older peer remain visible but cannot be selected
  as new participants until its seats feature arrives. Both binaries say
  the named bot's computer needs an update instead of going silent.
- Recap timestamps in the user's language and zone, using ICU4X date/time
  formatting. Both binaries matched the Turkish (`tr-TR`, Istanbul) date
  in the saved transcript and the bot's own recap. English defaults retain
  the reference spelling. The locale formatter is reused for a refresh;
  there is no extra idle work. The compiled ICU date data added about 1.28
  MiB to the Mac debug executable's text segment (not a release-size measurement).
- Remote activity sends the first change immediately and the latest pending
  change at most every 1.5 s; both the old reference fake-clock test and the
  Rust component test passed, with real two-resident group scenarios too.

Final Mac groups: Rust 12/12, TypeScript 10 pass and 2 explained skips.
Targeted Rust group components 16/16; TypeScript activity component 1/1.
Engine-sessions 54/54 and agents/holder 12/12 passed on the final code,
and the workspace check was clean. The last differential still agrees on
all six answers and group data, except the already listed Ask First field.
It reports 224 whole-home differences; the net three additions from the
previous run are again prior-area/transient lock, bot instruction, usage
database, queue-scan, artifact and setup bookkeeping paths.

Size: 8,553 non-test lines in Rust group modules versus 6,622 TypeScript
lines including the routes/settings/seat mail (1.29×, above the 1.2× aim).
About 800 net additional shared-integration lines include the group move
driver and common refactors, which are outside that direct comparison.

## Rounds and posted answers (#5289, #5290)

Deliberate differences from the frozen TypeScript box, which keeps passing the floor by mention
and round robin until two passes or the turn limit:

- One message from you opens one round (`groups::discussion`): those it names first, then each
  member once, lead first; a member's &name gives one reply, a name in a reply opens nothing. A
  round you open ends with its last word (no wrap-up); meetings and Keep Going still wrap up.
  `groups-rules.json`'s `nextSpeaker` vectors describe the old order and are no longer replayed;
  `discussion::tests` and `runner::tests::one_message_opens_one_round_even_when_bots_name_each_other`
  cover the new one, and the two-box binary case
  `after one message, two bots on two computers that name each other…` proves it across boxes.
- A bot is never told its own group lines again; the answer the host posts is marked where the bot
  lives (`metadata.kuvo.posted`): `runner::tests::a_bot_is_not_told_its_own_words_again_and_its_posted_answer_is_marked`
  and the two-box binary case `a bot's posted group answer is marked in its own conversation…`.

## Deliberate gaps

- Moving a group while a remote bot's agreed work is mid-flight is not proven.
  Both the reference and Rust key the work receipt by its original host
  (`groups/peer.rs`, `KeptWork.host`); handing that in-flight receipt to a
  new group host is deferred by the lead.
- The old fake-clock two-day give-up cases are not equivalent yet:
  `groups/peer.rs::follow_letters` renews durable letters rather than
  reconsidering each obligation on expiry; `received` currently needs an
  active report waiter. A removed peer's terminal failure and late-report
  recovery need further durable receipt routing, not another timer loop.
  This rare path is deferred by the lead.
