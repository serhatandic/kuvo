# A week's Undo history

A coding-agent message has a before-tree, its capture time in milliseconds and,
when the turn finishes, the paths its agent changed, those someone else changed meanwhile
(`others`), and the after-tree with its time (`after`, `until`): a row of the conversation's own
database ([its form](stored-formats.md#what-undo-notes-of-a-conversation)), so a turn saves its own
note and none of those before it.
A separately saved before-Undo tree allows Redo until the next prompt commits the
staged cut. The repository's worktrees use one bare object store in
`agents/snapshots`, with separate indexes. The real repository's index and refs
are never changed.

Undo and Edit never take back what stands above the message. So a message sent
during a turn gets its before-tree where its row is written, when its agent read
it, and not when it was sent (`TurnSnapshots::read`). One never read gets it as the
turn ends. Some agents never say they read one: the sign is their next step, which can
be a tool already changing files. So while a message waits for such a sign, the tree is
kept ahead, as it's handed over and after each tool, whenever no tool runs
(`TurnSnapshots::message_waits`): one capture at a time, and one that's late before it
began isn't made. The turn doesn't wait for Git: if a tool starts before the tree is kept,
if one still ran as the agent read the message, or if the read was only heard
later (a turn taken up after a restart), the note is `unsure`. Such a message
isn't offered for Edit, and Undo takes back only the conversation and says why.
Messages before it still can be: their notes cover what changed after them.

Only what the agent changed goes back (`session_store/whose_files.rs`). No agent says which
files it changed, a command's least of all, so one rule serves every agent:

- During a turn, a file is the agent's when it was changed last while one of its tools ran, or one
  of its subagents' tools: not a tool that only reads, not the step that waits for a subagent, and
  not the time a tool waited for the person to allow it (`askWaits` in `agent.json`, until the turn
  ends). A file moved or copied with an older time counts from when it came there; one gone, from
  its folder's last change. Anything else, also what can't be told, is someone else's and stays.
- A file that differs between one turn's after-tree and the next one's before-tree, or now, was
  changed by someone else since: it stays too. What an Edit or an Undo itself put back isn't
  counted (`ends_at`, `Staged`).
- What changes while a tool of another conversation runs in the same repository, as one of the
  agent's own does, can be either's: it stays.
- A file whose present contents no tree has (ignored by Git since, say) is never overwritten.

Redo has the same rule: a file that isn't as Undo left it (`revertTo`: the tree each was put back
from) stays as it is, and its answer names it.

What stays is named by Undo, Redo and Edit, and before Undo and Edit (`left`, `warning`). Three
limits. A file the person saves while a command of the agent's runs can't be told from the
command's own, so it goes back. A file the person changed during the turn and the agent changed
after them goes back to the turn's start, without the person's part: Redo brings all of it back to
the byte, but an Edit has no Redo. And notes from before `after` was kept say nothing of what
changed since, for the week they last.

## What a bot changed about itself

A request that changed a bot can be taken back like one that changed files. `OwnChanges` is the seam:
`kuvo_agents` calls it from Undo, Redo and Edit, and `OwnUndo` (`kuvo_work/src/work/own_changes.rs`)
answers it. Three kinds go with the messages:

- What had an Undo of its own (`und_` records: job, name, personality, model, a setting, a skill),
  the newest first. It goes by the same check as its button, so a later change by the person stays.
  A job changed by a yes on a card keeps such a record too.
- A bot's memory (`MEMORY.md`, `memory/`), noted around each turn as its repository is
  (`undo_note`, about `memory`), with the same rule for whose each file is. A turn that changed nothing of it keeps
  no note, as most don't: `undo_memory_since` says from when that's what a missing one means. Messages from before
  that stay without: that memory stays as it is.
- What it did there to its wake-ups and watches: set one, canceled one, or added a note to the one that
  waits for the person. Which is read in the conversation: the tool's result names it (`set`, `canceled`,
  `noted`), and a shell's `kuvo-wake` says it. What it canceled or added is kept whole in the wake-ups'
  database (`undo`): Undo puts one back or takes the note out, and Redo does it again. One whose time came
  meanwhile isn't sent late for that: it goes on at its next time, and one without another stays
  canceled, which Undo and Redo say. One the person canceled is never put back, also where they did so
  just before Undo reached it.

All of it is written to `run/undone/<session>.json` before anything changes. Whether that is then to be
undone, redone or let go is never kept beside it: the conversation says it (`SessionStore::stands`).
How far each of it is, is (`How`): what was taken back once isn't again, because whatever it's later
is the person's, and Redo puts back only what Undo took, never what someone had put back before.
Its header has `revert`: taken back. The message is there: put back. It's gone: final. So a box killed at
any point finishes the right one at its next start, before that conversation begins a turn. The rest of
Kuvo doesn't wait for it, and what may need another computer, a service or the app
(`ProposalKind::here`) isn't waited for either: it's done soon after, and tried again for a while.
So is a wake-up while an update is on trial, when none can be changed: Redo keeps it until then.

Undo, Redo, Edit and whatever finishes one cut short hold the conversation's own line
(`SessionStore::rewinding`) from their first step to their last. To anyone else, one under way looks
just like one that was stopped: its record is there and its messages are too, so it would be put back.

Nothing in a bot's memory that is a link, or is behind one, is read, written or removed. Memory that
can't be read, a wake-up being sent or a journal that can't be read (put aside as `.unread`) never keeps the
messages from going back: what they'd have taken along stays, and is named.

The store's `kuvo-snapshot-roots.json` records the latest time each distinct tree
was captured, including before/after and Redo trees; a reused tree need only be
kept once. Per-message time is checked separately, even when a newer message
has the same tree. A capture adds one line to `kuvo-snapshot-roots-changes.jsonl`
beside it, with the revision it makes, and nothing when the same files were captured within the
hour. The whole file takes the lines in at a compaction, or past 64 KB of them; lines at or before
its revision are over. While an update is on trial every capture writes the whole file, which is all
an earlier Kuvo reads. The file says `version` 1; captures and compaction stop at one they don't know. The resident starts maintenance after two minutes and
repeats it six hours after each pass. Even without an expired tree, a full
collection at least daily removes objects left by interrupted captures. Old worktree stores are joined first;
the first compaction imports recent tree IDs and capture times from existing
conversation notes. A disconnected worktree can be matched by tree identity.
An unreadable conversation prevents the first destructive pass on an
unmigrated store, but not collection of already migrated stores.

One maintenance operation runs at a time. Git packing uses one thread, a
bounded delta-window memory budget, background priority and a timeout.
Compaction traverses from the retained trees (not all unreachable objects), with
the old store available while it builds the new pack. Captures that arrive during
the rebuild are included in a bounded additional pack before publication.
A concurrent join or a file restore defers publication. Publish the pack and
index first, displace old packs and loose-object directories, and invalidate
the snapshot index caches before they can reference collected objects. The next
capture seeds its index from its last retained tree so a file that became ignored
doesn't disappear from the change history halfway through a turn. Legacy
private indexes are imported at the latest known capture time, and Undo/Redo
record their changed index too.
Retired data is deleted outside the async worker and repository lock. An
interrupted collection leaves either the old objects or the complete new pack;
the next pass removes any unfinished staging directory. No object age on
disk is a retention decision. If there are no recent roots, retire the whole
store by rename and remove it in the background. The history window bounds
the retained history, not the absolute byte size of a week's projects.

Undo preflight and stage both check the message time and tree availability.
When files are no longer kept, stage still records the conversation cutoff,
leaves files alone and returns the warning and availability flags. A staged
file revert pins the store while restoring; Redo cannot silently claim success
if its saved tree has expired. Requests go to the conversation's own computer.

## Rules for restore and worktrees

- A restore never replays work: schedules come back paused, and pending spools and agent inboxes stay held for the user to keep or discard, so a restored copy never answers or runs twice.
- A restored Work Queue item that a newer departure receipt (here or on another computer) says was handed off stays held with its files; a backup must never reactivate a handed-off item.
- Putting a worktree away never loses what a person made. `box/crates/kuvo_services/src/git/worktrees/room.rs` closes the folder to newcomers (`kuvo_store::folders`), checks nobody uses it, keeps everything, renames the folder aside, looks again, and only then records it as put away; until that record a stop halfway puts it back, after it the rest is cleaned up. Whoever needs a folder calls `Folders::enter`, which brings it back and holds it. Undo and Redo do so too. Kuvo touches only worktrees that carry its own mark (`kuvo-worktree` in their Git folder), and whatever can't be read or told leaves them where they are. What was kept stays for a week after the worktree is back. Deleting the last conversation deletes the worktree or what was kept of it; anything that changed in it after that is put away and kept instead.
