# 5.3 — group chats

Working checkpoint, not the completed row. The groups routes and the per-group
runner are wired into the resident. The remote seats and work handoff are on
its relay, not a client. The proof below distinguishes run cases from ports
that still need cases.

| Rust | TypeScript |
|---|---|
| `groups::store` | `groups/store.ts`: typed group, message, meeting, task and turn records; restore review receipts, retraction, trash |
| `groups::clock` | `groups/time.ts`: plan and repeat on your clock; reuses the wake-up calendar |
| `groups::rules` | `groups/rules.ts`: passes, quotes, mentions, turns, guest words, chat budgets, wrap-up parts, dependency rings, seat words and rules, transcript answers |
| `groups::changes`, `groups::view`, `groups::routes` | `groups/link.ts`, `groups/routes.ts`: make/edit validation, list/chat projection, HTTP and NDJSON |
| `groups::settings`, `Bots::group_settings` | `areas/group-settings.ts`: the computer's words and held-back rules; the separate client clock |
| `groups::discussion`, `groups::runner` | `groups/runner.ts`: per-chat discussion, passes, guests, limits, cancellation, work and meeting timers |
| `groups::named` | `groups/named.ts` and `areas/mentions.ts`: name blocks and group-member-first suggestions |
| `groups::seat` | `groups/seat.ts`: native agent conversations, separate from the bot's own, prompts and answers; read-only permissions; decline asks; work through the normal queue |
| `groups::peer`, `kuvo_peers::parts` | `groups/peer.ts`, `groups/post.ts`, `link/peers/seats.ts`: authenticated turn mail, multipart, deduplication and durable work, report, drop and memory letters |
| `groups::memory`, `groups::news` | `runner.ts` recaps/transcripts, `notices/news.ts` group notice words |

## Cases

| TypeScript test file and scenarios | Rust / outstanding |
|---|---|
| `test/agents/groups.test.ts`, `groups-rules.json`, `box-vectors.json` | `groups::rules::tests::existing_discussion_vectors` (all shared rules), `groups::clock::tests::existing_meeting_vectors` |
| `groups-link.test.ts` 86–117, 174–222, 340 | `view::tests::a_chat_as_clients_read_it`, `changes::tests::make_and_edit_validates_the_whole_change`; `groups.test.mjs` binary create, dedupe, read, mention, invalid edit, slash text, seats, undo and delete |
| `groups-link.test.ts` 127–164, 241–320, 346 | binary group and list NDJSON, edit and message events, peer joinable list and memory; finer activity/held-title cases still pending |
| `groups-kept.test.ts`; `bridge-tests/groups.test.js` 58, 103, 121, 140 | Saved split-bridge list fallback, retries while bridge down and separate bridge directory catch-up no longer apply to the single resident. Name resolution uses the combined catalog. |
| `groups-box.test.ts` 80–130, `group-mentions.test.ts` | `named::tests::members_rank_first_and_are_not_named_again`; binary mention route; owner lookup and name block tampering cases pending |
| `groups-box.test.ts` 143–201 | trash in `store::tests::review_and_undo_are_kept`, group notices projection, bot cleanup callback, binary delete and migrated-memory catch-up (known bot forgets, unknown waits); agent activity and bots-left recovery pending |
| `groups-runner.test.ts` 87–136, 836 | All seats use the native agent path; old engine-only account/model fallback scenarios (87–136) have no engine-seat equivalent. `groups-live.test.mjs` actual Claude/Codex group proof; native signed-out note (836) has a binary case against both implementations. |
| `groups-runner.test.ts` 147–315, 339–442, 565–584, 896–913, 975, 1068–1092 | discussion order, pass and guest/mention rules in vectors, runner scenario, `steering_is_kept_before_stop_and_a_cancelled_seat_never_posts_words`, binary read-only seats, undo/delete and agreed work. Still need guest-while-running, wrap-up/limits/Keep Going and detailed activity cases. |
| `groups-runner.test.ts` 472–506, 928–954, 1003, 1109 | meeting vectors, `clock::after_meeting`, work uses the normal bot queue; held work and recovery scenario pending |
| `groups-runner.test.ts` 526–549, 611–655, 681–816 | `store::tests::review_and_undo_are_kept`, `runner::tests::a_saved_turn_is_followed_on_restart_without_repeating_its_prompt`, binary held import/duplicate/activate/hold/unreadable transcript after restart/guarded release/seat remains. TS sync-hook injection is not available across the binary; common Rust durable writes are reused. Public group move transport follows the shared 4.6 driver. The separate bridge update fence is obsolete; Rust-to-Rust holder adoption still applies. |
| `groups-runner.test.ts` 853–881, 1126; `groups-box.test.ts` 201 | `memory` unit test, peer remember/forget and migrated-memory binary cases; bot cleanup callback, bots-left recovery scenario pending |
| `group-settings.test.ts` 75–120, `time-zone.test.ts` 138 | `settings::tests::the_computer_owns_rules_and_the_client_owns_only_its_clock`, `unavailable_settings_retain_the_last_complete_set_and_first_use_defaults`, meeting vectors; the reference split-bridge clock delivery is replaced by one shared box clock. Both boxes apply changed seat permissions at the next turn (TS clears its checked-seat cache; Rust recomputes the rules before every turn). Other time-zone scenarios belong to the setup clock. |
| `groups-peers.test.ts` 310–537, 865–968, 1025–1056 | peer turn protocol, signed-sender check, ownership check, turn retry, result journal, old-seat cleanup, size limit, new-seat and steering code. Binary two-resident remote seat and drop proved; still need dedicated lost result, duplicate, remote bot move, outage/restart and stale sender cases. |
| `groups-peers.test.ts` 558–633, 751–851, 999–1011 | binary remote agreed-work/report case proves handoff to bot’s own conversation and kept peer-work result; the peer-restart case follows an accepted native prompt without the group host and fails an unadmitted part. Held, lost letter and work movement scenarios pending |
| `groups-peers.test.ts` 650–721 | memory unit scenario and binary peer transcript/forget; monotonic memory, multipart and activity code; detailed long/late memory and throttled-activity cases pending |
| `bridge-tests/seats.test.js`, `mac-peers.test.js` 320, 395 | shared seat envelope/parts and real authenticated two-box relay; `parts::tests::durable_seat_mail_keeps_its_sender_and_letter_on_every_part`; detailed two-day give-up/restart cases pending; separate split-bridge follow on reconnect obsolete |
| Work Queue seat case 30, deleted bots' `run/bots-left.json`, group notices | binary group seat adds a queue item but does not start work; refuses send_message and start_session with the reference words. Native tool caller ownership check, bot deletion hook and notice projection; bots-left recovery still needs proof |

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
bundle, queue payloads, ownership switch, activation and guarded release.
A group brings its messages, meeting, Work Queue and forwarded decisions,
but not its bots' seat conversations.

The public binary case moves a group with two remote seats and a queue item
to the seats' computer, checks its transcript/queue, and continues the
discussion. TypeScript passes this common case (seven group cases passed on the merged tree, plus the separately run signed-out note case). Its continuity subcase is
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
durable multipart seat mail 1/1. Cross-platform proof remains pending.

The peer-work restart case also passes both boxes: the computer hosting the
bot completes a saved report from its own conversation while the group host
is away, and fails a saved part that never reached the bot. No new model
prompt is sent. On the merged Mac tree, workspace check is clean, Rust
groups 11/11, engine-sessions 54/54, holder/agents 12/12, native move cases
3/3; TS common groups 9/9 plus the two explicit continuity skips.

## Deliberate gaps

- Moving a group while a remote bot's agreed work is mid-flight is not proven.
  Both the reference and Rust key the work receipt by its original host
  (`groups/peer.rs`, `KeptWork.host`); handing that in-flight receipt to a
  new group host is deferred by the lead.
