# A bot's memory

A bot has one memory, the same whichever coding agent runs it. It's in the bot's own folder, so
it goes wherever the bot goes and is in the backups.

```
bots/<id>/
  MEMORY.md        what the bot needs every time, short
  memory/          details, one file per subject, each named in one line in MEMORY.md
  memory-brought   there once what Claude Code saved for it was brought into memory/ (1: as the
                   box started or it left for another computer; 2: at its first turn after, or made
                   since)
  memory-sort      there while the bot is still to be asked, once, to sort what was brought
  memory-tidied    how much its memory held after the bot was last asked to tidy it, or less since
  memory-copies/   its memory as it was each time before that, by when
  workspace/       where it works (or its project's folder)
```

What belongs in it: what the bot would get wrong without it (lessons, know-how that's hard to find
again, how things are set up, what the user prefers and why). What doesn't: its job (`job.json`),
passwords or keys (the Vault), and what's in the Work Queue, the code or the conversation already.
The words a bot is told about it are `instructions` and `memoryWords` in
`box/resources/shared/bot-words.json`.

## Loading (`box/crates/kuvo_agents/src/bot_memory.rs`)

A conversation is a bot's when its header says `kuvo.bot` and that bot's folder names it
(`bots/<id>/session`). As each of its turns starts, the box puts `MEMORY.md` at the end of Kuvo
Code's instructions for it, up to `LIMIT` (8 KB), cut at a line's end; a longer one is cut and the
bot is told so. Nothing is deleted.

What the conversation was given is kept with it (`kuvoMemory` in its `agent.json`): its
instructions stay the same while it goes on, so it's given `MEMORY.md` once, not with every
message, and its prompt stays cached. It's given again, as the file is then:

- when the conversation starts;
- after it's summarised (a completed summary row written);
- on another computer (a move: this computer's `machine-id` and home differ);
- with another agent (Claude Code, Codex…; another account of the same agent isn't another).

Each agent takes a change of its instructions its own way: Claude Code starts again with the new
system prompt (the whole prompt is cached again once), Codex is told what changed ahead of the next
message, OpenCode's entry is replaced (it says the new one supersedes the old), Cursor and the ACP
agents (Grok, Antigravity) get their instructions again with it. What's dropped is named by how it
starts, not said again (`told.rs`). These moments cost that once; a summary or a new agent rebuilds the cache anyway.

The bot's own edits are in its conversation already: at the end of each turn the box notes the
file as it is, so they aren't said back. An edit made outside it (the user by hand, a restore in
Library, another computer), between its turns or during one, is said once, with its next message,
ahead of it: the instructions don't change, so it costs only those words. It counts as said once
that turn has gone: a turn that failed says it again with the next. A `MEMORY.md` that's a link is
read through it.

An edit during a turn is the bot's own if a tool call of its that names `MEMORY.md` ended as the
file was last written, or later; otherwise it's said. So a bot that changes the file without naming
it (a script, a subagent) hears its own edit once. One case is still missed: somebody's edit the bot
then writes over or adds to in the same turn, naming the file but not reading it again. Nothing the
agents report tells those apart.

The agents' own memories are off for bots' runs, never in the person's settings, and on for every
other conversation: Claude Code's auto memory (`CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` for the run),
Codex's memories (`features.memories`, `memories.use_memories` and `memories.generate_memories`
false in the thread's config), Grok's (`--no-memory` for the bot's own process). Cursor has no
switch, Antigravity no documented one (below), and OpenCode keeps no memory of its own.

### Antigravity's own memory

Kuvo doesn't disable Antigravity's own memory, for bots or anyone else: `agy` 1.5.27 has no
documented control for it. Neither Google's command reference with its settings list
(https://antigravity.google/docs/cli/reference.md) nor the settings schema
(https://antigravity.google/schemas/v1/settings.json) lists a memory or knowledge switch. Whether
that memory runs for a given account under `agy acp` isn't known.

It's apart from the bot's memory: a bot on Antigravity gets and writes its `MEMORY.md` as with any
agent. Anything `agy` keeps itself is in its profile, which every conversation on that account
shares, so it could carry between bots and ordinary sessions.

## Tidied once it has grown (`box/crates/kuvo_agents/src/bot_memory/tidy.rs`)

Once `MEMORY.md` is over `LIMIT`, or the files in `memory/` hold over 100 KB together, the bot is
asked to tidy its memory: merge, replace, and drop what's out of date. 100 KB is about what a bot can
still read through in one turn (some 25,000 tokens); what was brought over from Claude Code isn't
counted, as it stays. It's asked ahead of a message it got anyway, never in a turn of its own, and
not in the turn that sorts what was brought over.

First the memory is copied whole to `memory-copies/<ms>/`, written beside it and there under its
name only once it reads back the same, every byte its own (`verified_copy`). Where that can't be done
(a disk error, a link in it, over 16 MB), the bot isn't asked, and nothing else tells it to shorten its
memory. It's told where the copy is, so it can bring something back. The copies go wherever the bot
goes and are in the backups, every file of them. Together they hold up to 64 MB: past that the oldest
go, never the newest.

As that turn ends, what the memory holds is kept in `memory-tidied`, and lowered when it shrinks
later. The bot is asked again only when it's over the limit and half as big again as that. A turn
that failed or that the user stopped asks again with the next message; the copy from before it stays.

## Read and changed on the bot's page (`box/crates/kuvo_work/src/bots/memory.rs`)

`GET kuvo/bots/:id/memory` (feature `bots.memory`) is a read of its own, apart from the page's:

- the list: each note's title, about two lines of what it says, when its file last changed and its
  revision; newest change first, with `MEMORY.md` on its own (`always`). Asked with the `revision`
  a client has (`known`), an unchanged list isn't sent again;
- the texts: only the notes a client names (`text`, or `texts=all`), 256 KB in one answer; what
  didn't fit is asked for next. The app reads the list as a bot's
  page opens and the texts it hasn't got as Memory opens, so opening a note waits for nothing
  more, and an open page nobody changes costs nothing.

A file may start with lines meant for agents (`---`, `name`, `description`…). They're never in the
text; the summary there, where it's one line, is said as `summary`. A save puts the header back as
it is in the file now, with only its summary changed, and keeps a byte-order mark and line ends.

`PUT` names the revision the change started from and the words as they were then (`base`). If the
bot changed the note meanwhile, both changes are kept when they're in different places. Otherwise
nothing is written: 409 says both (`theirs`, `yours`) and the note as it is now, and the person
picks. A note the bot removed is only written again on their word (`revision` empty). A file is
replaced whole, never half written.

`DELETE` removes one note (feature `bots.memory.remove`), at once and with a way back. Its file is
moved whole, header, permissions and date with it, to `trash/notes/<id>/` in this computer's Kuvo
folder; the client chose the ID, so asking twice removes once. A note that isn't as the client read
it stays, and 409 says what it is now. Then the items of `MEMORY.md`'s lists that lead to that note
and to no other are taken out; a sentence that mentions it stays, it says more than where the note
is. `removed.json` beside the file has them word for word before they go. `POST …/memory/restore`
places the file back, never over one the bot wrote there meanwhile, and each item beside the line
it stood under, or else over: an empty line is no neighbor to go by. Removed notes stay 30 days; those older go when the next one is removed.

An app from before this reads the notes with the page (`memory`, one text with `memoryFile`) and
saves with `PATCH kuvo/bots/:id`; an app with it does the same with an older computer.

## Bringing over what Claude Code saved

The box written in TypeScript started Claude Code with its memory in the bot's `memory/`; the Rust
box before this one left Claude Code to keep it in its own folder, `projects/<workspace>/memory/`
of each Claude Code folder it ran with. As the box starts, before any bot runs and before any
moves, each bot here not brought over yet (`memory-brought`) gets:

1. every file of Claude Code's folder for its workspace, in your own Claude Code folder and each
   of its accounts in Kuvo Code, copied into `memory/`; one whose name is taken by different words
   is kept beside it (`setup-1a2b3c4d.md`, from its contents' digest);
2. Claude Code's lists of them (its `memory/MEMORY.md` and each folder's) made one,
   `memory/claude-code.md`, each line once, with `MEMORY.md` naming it in one line; the earlier
   box's list is kept word for word beside it (`memory/claude-code-earlier.md`) before it goes;
3. `memory-sort`, so its next message (never a turn of its own) asks it once to sort them. It
   isn't in backups, so a restore doesn't ask again.

As the bot's first turn after that starts, the same is done once more (`memory-brought` 2), for
what a Claude Code taken up from before the update, its own memory still on, saved meanwhile; it
asks again only about what's new. That turn also does it for a bot not brought over yet: one a move
held as the box started, or one that came from a computer that hadn't done it. A bot made since
starts with `memory-brought` 2: its own `memory/` is never taken for Claude Code's. A file that
can't be read whole stops it for that bot, changing nothing more; it's tried again at its next turn
and the next start.

A computer reads only its own Claude Code folders. So a move does the same for the bot it holds just
before packing it (`bring_over_leaving`): what this computer's Claude Code has goes with the bot, and
its first turn on the other computer brings what that one's has. If it can't be read here, the bot
goes without it and this computer keeps the files.

Links aren't followed, hidden files are left, and nothing in Claude Code's folders is changed or
deleted. A bot in a project keeps the project's Claude Code memory where it is. Each step is whole
or not done, and doing it again after any of them ends the same, without a second copy.

Not brought, and left where they are in Claude Code's folder:

- what's on a computer whose box didn't bring it before the bot left (an older box, or a move
  already past its switch as the box updated). The bot's new computer can't read it there, and
  nothing that came with the bot says it exists;
- a bot whose workspace path is so long that Claude Code shortens its folder's name with a digest:
  how it makes that isn't documented, and a guess could take another bot's folder;
- files in folders inside Claude Code's `memory/`: it writes them flat, and what one there would
  mean isn't documented.
