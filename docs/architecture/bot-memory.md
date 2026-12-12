# A bot's memory

A bot has one memory, the same whichever coding agent runs it. It's in the bot's own folder, so
it goes wherever the bot goes and is in the backups.

```
bots/<id>/
  MEMORY.md        what the bot needs every time, short
  memory/          details, one file per subject, each named in one line in MEMORY.md
  memory-brought   there once what Claude Code saved for it was brought into memory/ (1: as the
                   box started; 2: again at its first turn, or made since)
  memory-sort      there while the bot is still to be asked, once, to sort what was brought
  workspace/       where it works (or its project's folder)
```

What belongs in it: what the user told the bot about how to work and why, how things are set up,
where ongoing work stands. What doesn't: its job (`job.json`) and passwords or keys (the Vault).
The words a bot is told about it are `instructions` and `memoryWords` in
`box/resources/shared/bot-words.json`.

## Loading (`box/crates/kuvo_agents/src/bot_memory.rs`)

A conversation is a bot's when its header says `kuvo.bot` and that bot's folder names it
(`bots/<id>/session`). As each of its turns starts, the box puts `MEMORY.md` at the end of Kuvo
Code's instructions for it, up to `LIMIT` (8 KB), cut at a line's end; a longer one is cut and the
bot is told to move details into `memory/`. Nothing is deleted.

What the conversation was given is kept with it (`kuvoMemory` in its `agent.json`): its
instructions stay the same while it goes on, so it's given `MEMORY.md` once, not with every
message, and its prompt stays cached. It's given again, as the file is then:

- when the conversation starts;
- after it's summarised (a completed summary row written);
- on another computer (a move: this computer's `machine-id` and home differ);
- with another agent (Claude Code, Codex…; another account of the same agent isn't another).

Each agent takes a change of its instructions its own way: Claude Code starts again with the new
system prompt (the whole prompt is cached again once), Codex and OpenCode are told what changed
ahead of the next message, Cursor and the ACP agents (Grok, Antigravity) get their instructions
again with it. These moments cost that once; a summary or a new agent rebuilds the cache anyway.

The bot's own edits are in its conversation already: at the end of each turn the box notes the
file as it is, so they aren't said back. An edit made between its turns (the user by hand, a
restore, another computer) is said once, with its next message, ahead of it: the instructions don't
change, so it costs only those words. It counts as said once that turn has gone: a turn that
failed says it again with the next. One made while the bot is at work counts as its own. A
`MEMORY.md` that's a link is read through it.

The agents' own memories are off for bots' runs, never in the person's settings, and on for every
other conversation: Claude Code's auto memory (`CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` for the run),
Codex's memories (`features.memories`, `memories.use_memories` and `memories.generate_memories`
false in the thread's config), Grok's (`--no-memory` for the bot's own process). Cursor has no
switch, Antigravity no documented one (below), and OpenCode keeps no memory of its own.

### Antigravity's own memory stays on

A bot on Antigravity gets and writes its `MEMORY.md` as with any agent, but `agy` may also keep
notes of its own. They'd be in its profile, which every conversation on that account shares, so
something a bot learned could reach another bot or an ordinary session, and the other way round.

Kuvo doesn't turn it off because `agy` 1.5.27 documents no way to. What was read, in the installed
program's own text (macOS, without running it), and its `--help` before that:

- `--settings` takes `settings.json` keys for one run, which is how a bot alone could be given one,
  but no memory or knowledge key was found among the settings' names, its changelog names none, and
  `--help` has no flag for it;
- its guide to JSON configuration (`agy-customizations/docs/json_configs.md`) covers only
  `skills.json` and `plugins.json`;
- it does carry instructions for a memory across sessions (a `global` and a `project` one, with
  `memory_read`, `memory_search` and `memory_write`), and internal names such as
  `enable-native-memory` and `disable_auto_generate_memories`. None is documented as something a
  person can set, and they look like Google's own switches, so Kuvo doesn't pass them: a key `agy`
  ignores would only look like it's off.

Not known: whether `agy acp` has that memory on for a given account (reading the program can't
say), and whether Google's online settings list, which `agy`'s guide points to for every key
(`https://antigravity.google/docs/cli/reference.md`), names one; it wasn't read. Once a documented
key or flag exists, give it to bots only: have `launch` and `launch_key` in `acp/antigravity.rs`
read `mode.bot` (neither does now), as `acp/grok.rs` does, so a bot never shares a process with an
ordinary session.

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
asks again only about what's new. A bot made since starts with `memory-brought` 2: its own
`memory/` is never taken for Claude Code's. A file that can't be read whole stops it for that bot,
changing nothing more; it's tried again at the next start.

Links aren't followed, hidden files are left, and nothing in Claude Code's folders is changed or
deleted. A bot in a project keeps the project's Claude Code memory where it is. Each step is whole
or not done, and doing it again after any of them ends the same, without a second copy.
