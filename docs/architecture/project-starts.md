# What a project starts by itself

A project's own files can make an agent start programs: MCP servers, hooks, plugins, sign-in helpers.
They can also change where its requests go, what its commands run in and what runs without asking.
None of that is the agent's doing, so its approval mode doesn't ask about it. Kuvo does: until the
person has said yes to all of it, agents work in the project without it. This is
`kuvo_agents::project_starts`.

## What's read

`read(home, folder, person)` looks through the files each agent takes from a project, from the top of
its repository down to the conversation's folder. It runs nothing and fills in no reference. The
person's own folder and settings are never a project's.

Each thing found is an entry: the agents it starts for, its kind, name, what it is as the file has it,
and its file. Its digest covers all of that and the content of the project's files it names, so a
hook's script that changes makes it another entry. A settings file that can't be read is an entry too:
nobody knows what it starts.

- A worktree Kuvo made counts as its project. The same entry has the same digest there; one that
  differs, like in a stranger's pull request, is another entry and has no yes.
- Claude Code takes the main checkout's `.claude/settings.local.json` in any Git worktree. So does the
  reader.
- An agent's own note that a folder is trusted is not a yes.

## Held until all of it has a yes

It's all or nothing for a project. While one entry has no yes, every agent the project has something
for starts without the project's things (`View::holds`). A no, or something new or changed, holds it
again until the next yes. An agent the project has nothing for starts as always.

What isn't dangerous still reaches the agent: instructions, skills, commands and agents, without what
runs by itself in them, and what the project forbids.

One kind of entry never holds a project (`asks` is false): the rules in an agent's uncommitted settings
(`.claude/settings.local.json`), which someone who uses Claude Code in the terminal has in most
projects. Without a yes those rules don't count, and Kuvo asks as usual.

A yes or a no counts from each conversation's next turn. The conversation goes on.

## The answers

They're in `box/settings.db`, area `project-starts`: a row for each entry, `{folder, digest, agents,
kind, name, answer, at, met}`, by the project's folder on this computer. `met` is when it last counted,
to within a month. A row not met for a year goes, and there are 2,000 at most. An older version ignores
the area, and starts agents as it did. While the answers can't be read, nothing counts as answered.

Only the person's click writes them: `POST kuvo/project-starts` answers the app and paired computers,
and no agent's tool leads there. An answer names the digests that were shown. If one of them is no
longer there, the whole answer is refused.

`GET kuvo/project-starts/events` is for a conversation that's open: everything once, then only what
changed. Nothing is sent to anyone who isn't looking.

## What it doesn't do

- **It doesn't follow a program further than the files its entry names.** Where a hook runs
  `npm run check`, a change to what `check` does isn't noticed. The routes say so (`followsFurther`).
- **It doesn't judge.** There's no list of trusted publishers and no scan of scripts.
- **Antigravity can't be held.** It has no way to be started without a project's things, and the
  routes say so (`holds`).
- A skill in a folder below the one the conversation works in isn't listed. Claude Code finds those
  when it works there.
- Claude Code counts a committed file's `allow` rules only where the person accepted its own question
  about the folder. That answer is theirs, and those rules aren't entries.

## How each agent is held

**Claude Code** (`claude_start.rs`) has no switch for a project's programs alone, so it starts without
the project's settings (`--setting-sources user`) and gets the rest handed back:

- `--add-dir` with the conversation's folder, for its `CLAUDE.md` and rules. Those of the folders above
  it and `CLAUDE.local.md` go into Kuvo's instructions: giving it the folders above would let it read
  more than it may without asking.
- `--plugin-dir` with Kuvo's copy of the project's skills and commands, without hooks, the tools they
  allow themselves and inline shell. The copy is one of the skill sets in `run/agents/skills`, kept
  while a process names it.
- The project's agents, in `initialize`. One Kuvo has by that name wins.
- What the project denies or has asked about, in the one `--settings`.

Where only uncommitted rules have no yes, it starts with `--setting-sources user,project` and gets the
uncommitted file back without them.

What it's started with has a key (`claudeProject` in its holder's meta). When that changes at a turn, it
starts again with `--resume`, as for changed skills. A change in what's left out changes nothing. While a
command it left running is still at work, it goes on as it is until that ends.
