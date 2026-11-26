# 5.3 — group chats

Checkpoint, not the completed row. The data and discussion rules below are not
yet connected to the resident's routes; the box does not advertise them.

| Rust | TypeScript |
|---|---|
| `groups::store` | `groups/store.ts`: typed group, message, meeting, task and turn records; restore review receipts, retraction, trash |
| `groups::clock` | `groups/time.ts`: plan and repeat on your clock; reuses the wake-up calendar |
| `groups::rules` | `groups/rules.ts`: passes, quotes, mentions, turns, guest words, chat budgets, wrap-up parts, dependency rings, seat words and rules, transcript answers |
| `groups::changes`, `groups::view` | `groups/link.ts`: make/edit validation and client list/chat projections |
| `groups::settings`, `Bots::group_settings` | `areas/group-settings.ts`: the computer's own words and held-back rules; the separate client clock |
| `groups::discussion` | `runner.ts`: one discussion's next action, passes, guests and limits |
| `groups::named` | `groups/named.ts` and `areas/mentions.ts`: name blocks and group-member-first suggestions |
| `groups::news` | `notices/news.ts`: meeting and part-completed notice words |

## Cases

| TypeScript | Rust / outstanding |
|---|---|
| `test/agents/groups.test.ts`, `groups-rules.json`, `box-vectors.json` | `groups::rules::tests::existing_discussion_vectors` (all the shared rules), `groups::clock::tests::existing_meeting_vectors` |
| `groups-link.test.ts`: 86, 99, 117, 182, 200, 340 | `view::tests::a_chat_as_clients_read_it`, `changes::tests::make_and_edit_validates_the_whole_change`; route and event tests still needed |
| `groups-link.test.ts`: other cases, `groups-kept.test.ts`, `bridge-tests/groups.test.js` | Pending resident routes, event streams, member/owner lookup; saved split-bridge list fallback is not needed in the resident |
| `groups-box.test.ts`: 189 | trash in `store::tests::review_and_undo_are_kept`; notice and seat cleanup pending |
| `groups-box.test.ts`: other cases, `group-mentions.test.ts` | Name blocks and ranking in `named::tests::members_rank_first_and_are_not_named_again`; pending route, move fences, agent event and memory integration |
| `groups-runner.test.ts`: discussion order, guest, pass, undo, wrap-up, limits, recovery | discussion state, rules vectors and durable store tests cover components; full runner scenario still required |
| `groups-runner.test.ts`: other cases | Pending seat execution, steering, recovery, work handout, memory, permissions, events and meetings |
| `group-settings.test.ts`, `time-zone.test.ts`: group consumer | `settings::tests::the_computer_owns_rules_and_the_client_owns_only_its_clock`, meeting vectors; resident consumer and invalid settings fallback scenarios pending |
| `groups-peers.test.ts`, `bridge-tests/seats.test.js`, `mac-peers.test.js` | Pending group seat mail, durable retry and result recovery; split bridge heartbeat only is obsolete |
| Work Queue seat case, deleted bots' `run/bots-left.json`, group notices | Pending connection to group owner and seat execution; notice projection has a unit test |

## Decisions

- No eager group tasks or recurring scans on a computer without a group;
  start on first use and stop on last deletion. The scheduler is still to be connected.
- No Autopilot or Plan mode; slash text is ordinary chat text.
- Seats run on the coding agents path, including OpenCode, not the engine.
- Optional fields absent on the wire, even if read as null from an earlier file.
- Store uses the common durable private writes and preserves unknown record fields;
  it does not mistake an unreadable transcript for an empty conversation.
- Meeting calculations use the shared wake-up clock, not a second calendar implementation.

On macOS the ten targeted group component tests pass, including the original rule and calendar vectors.
Binary conformance, side-by-side file and answer comparisons, real model run,
and the four-platform proof remain pending.
