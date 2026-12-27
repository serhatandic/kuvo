# What a project starts by itself

A project's own files can make an agent start programs: MCP servers, hooks, plugins, sign-in helpers.
They can also change where its requests go, what its commands run in and what runs without asking.
None of that is the agent's doing, so its rules don't ask about it. Kuvo does: until the person has
said yes to all of it, agents work in the project without it. In Full Access nothing is asked, and all
of it starts unless the person said no. This is `kuvo_agents::project_starts`.

## What's read

`read(home, folder, person)` looks through the files each agent takes from a project, from the top of
its repository down to the conversation's folder. It runs nothing and fills in no reference. The
person's own folder and settings are never a project's.

Without a repository the conversation's folder is the project (`Found::top`), and those above it are read
too. `Found::levels` is always from the farthest down, so what's nearest comes last and counts for a name
that's there twice. Whoever needs the project or the conversation's folder takes `top` or `folder`, never
a place in that list.

**OpenCode stops at no repository** (2.2.6, 2.4.4 and 2.6.7): it takes `opencode.json(c)` and `.opencode`
of every folder up to the disk's top, from the folder's path as it was given. So a submodule, a clone in
another project or a folder reached through a link has more above it than its repository. All of that is
read too, by both paths, for OpenCode alone (`Found::above`), but for the person's own folder. The answers
are still the repository's own: a no to the project around it isn't one here, nor is a yes.

Each thing found is an entry: the agents it starts for, its kind, name, what it is as the file has it,
and its file. Its digest covers all of that and the content of the project's files it names, so a
hook's script that changes makes it another entry.

A plugin counts with all that's in its folder (`content.rs`): each file's content, or, where that's over
4,000 files or 12 folders deep, or the plugin is the project itself (`"./"`), the name, size and times of
everything below, links in the project included and `.git` left out. The times are this computer's, so such a
one asks again in each worktree. Over 500,000 files nothing can tell a change (`Entry::untold`): it says so,
and no yes to it counts. A file or folder that can't be read counts by what's in it, also where it's a link
to somewhere else.

An entry's names, commands and file names are shown
on one line each, with every hidden sign written out.

### A file is plain, or it can't be read

Each agent has a parser of its own, and they don't agree on everything a file can hold. So there's one
rule for every file (`plain.rs`): **where the reader and an agent could read it differently, it's an entry
"Can't read …"**, which holds the project like any other. It's never an empty result. That goes for:

- settings with a reference (`{env:…}`, `{file:…}`) anywhere but whole in one text or after `//`: OpenCode
  fills those in before it reads the file, so one can open or close a comment;
- a name that's there twice, or that JavaScript takes for something else;
- line breaks and control signs only some take for a line's end;
- a header that doesn't begin with the file's first line, has no end, or has a `---` that isn't a line of
  its own.

Names of files and fields count in any case (`skill.md`, `Allowed-Tools`), as a disk may not tell them apart.
A new kind of file is read through `plain` too.

**What Kuvo hands on itself is what was read.** The tool relay starts the servers of a project's
`opencode.json` for every agent. It takes them from the same result the card is made from
(`Found::handed`), and never reads the file again. References are filled in within a text's own value,
so what they bring can't become another setting.

The files that were read in two ways are a table, `protocol/conformance/fixtures/project-starts-odd.json`.
The reader's tests, the relay's and a scenario with the real OpenCode all go through it. Add a row for a new one.

### Each agent's own way of reading them

The card and the digest are made from what that agent would use, not from what a file seems to say. Each
agent has one table, in its file in `project_starts/`: which files it reads, which field turns a server
off, what decides what of it runs, and the settings known to start nothing and reach nowhere
(`HARMLESS`). **Any setting that isn't in the table is an entry** (kind `setting`): shown, and held. When an
agent gets a new setting that's harmless, add it there.

| Agent | A server is off by | What decides what runs | Also counts |
|---|---|---|---|
| Claude Code (2.1.358) | – (Kuvo hands on its servers) | – | the hooks and plugins of its settings are Grok Build's too |
| Codex (0.180.0) | `enabled = false` only | `command` before `url` | files an agent names in `config_file` |
| Grok Build (SDK 1.6.0, 1.7.0) | nothing: `disabled` and `enabled` say nothing to it | `command` before `url` | `.claude/settings.json`, `settings.local.json` |
| OpenCode (2.2.6, 2.4.4, 2.6.7), and Kuvo's relay | `disabled: true` in `mcp.servers`, `enabled: false` in `mcp.<name>` | `type` | `references`, and addresses in `instructions` and `skills` |
| Antigravity | `disabled: true` | `command` before `url` | its folder by any of its names (`.agents`, `.agent`, `_agents`, `_agent`), and the folders `plugins.json` names |

- An entry says what runs first, then every other field that could matter on a line of its own: the
  folder, headers, a provider's package. Up to 40,000 characters are shown. If there are more, it says how many.
- One Codex settings file can turn on a server another file turned off. It's then an entry with both.
- Whether an entry is a program or an address comes from the field it's in (`connects`), never from how
  the text begins: a program can be called `https://…`.
- A project that turns off the person's own hooks (`disableAllHooks`) is an entry, and so is a skill that
  allows itself tools, whichever they are.
- Grok Build fetches the plugins `.cursor/settings.json` names and starts what's in them. Each is an entry
  with its address.
- A skill's inline commands are looked for in all of its text. Claude Code ends a header at any `---`, also
  in the middle of a line, so what looks like the header can be text that runs.
- Codex ignores a project's addresses, providers and `notify`. They're entries all the same, as an older
  one may not. It runs none of a project's hooks before the person trusts them in Codex, so those aren't.

### The files as the conversation has them

- A worktree Kuvo made counts as its project. The same entry has the same digest there; one that
  differs, like in a stranger's pull request, is another entry and has no yes.
- Claude Code takes the main checkout's `.claude/settings.local.json` in any Git worktree. So does the
  reader. What that file names runs in the worktree, so it's the worktree's copy that counts. The main
  checkout's counts where the worktree has none, or where the file names it by its full path.
- Skills in folders below the conversation's are found too (`below.rs`), as Claude Code finds them once it
  works there. Git's own list of files names those that came with the project, however far down. Folders up
  to two levels down are looked in besides, or four without a repository.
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

## In Full Access

A conversation in Full Access starts with all the project brings, unasked. `view_for(…, session, …)` says
so for the conversation, by the one function for modes (`kuvo_store::session_rules::mode`), read anew at
each turn. So it goes by its own mode, whoever started it, and Full Access that this computer doesn't
allow doesn't count. A read that's for no conversation in particular goes by the answers alone.

- **It's no yes.** The same project in another mode still asks. What started is noted (a row without an
  `answer`), so Settings lists it with Turn Off.
- **A no wins,** also once something changed or came since: while the last answer to the project, or to
  something of a name that's there, was no, it stays held in Full Access.
- While the answers can't be read there may be a no, so the project is held.
- **A no that's lost is never a yes** (`View::doubt`). Until the person answers, everything asks, in Full
  Access too, where a no could be meant: the answers were there and are gone (below), nobody can say
  whose worktree this is (`worktrees.json` is damaged), the same thing has a no in another folder, or a
  project with a no is gone from its folder and this one has its name or something of the same name.
- A conversation from before there were modes, which runs without asking because nobody ever chose, isn't
  in Full Access here. It asks.
- **A change of mode counts from the next turn.** The agent then starts again with or without the
  project's own, and what it had started for the project ends with it. A tool server Kuvo runs for the
  conversation ends too (`Servers::ungiven`). While a command the agent left running is still at work,
  the agent goes on as it is until that ends.
- In OpenCode, conversations in one folder can go by different modes at the same time. One that's held is
  on the server for held projects, one in Full Access on the shared one, and neither has the other's.

## The person's own servers keep their names

In every mode a project may add tool servers, and turn one of the person's off for its folder. It never
puts one in the place of theirs (`own_servers.rs`). An agent left to itself has the project's.

- Servers Kuvo hands on: the person's settings are the first layer, and win
  (`tool_relay::settings_servers`). While those can't be read, none of a project's is handed on. Claude Code has only these.
- An agent that's held reaches Kuvo's tools like any other, by the private socket with its conversation's
  key. The project's own programs have no key, as none of them is started. After a restart the relay looks
  a conversation's servers up by the conversation, so a held one's project adds none.
- Codex mixes the two field by field, with a thread's settings over both. So Kuvo gives the thread the
  person's, with what the project adds emptied. Where that can't leave exactly theirs, like a command
  beside an address or a `KUVO_TOOL_…` variable of the project's, the project is held for Codex.
- Grok Build has what it's given over any file, so Kuvo gives it the person's. One that only its file can
  say (a `${…}` reference, a sign-in of its own) has the project held for Grok Build.
- OpenCode has the last one it reads. Kuvo's plugin there puts the person's back before anything starts.
  Theirs is in `run/agents/opencode-own-servers`, in a file for each such folder, as their settings have
  it, with references not filled in (`opencode/own.rs`).

## The answers

The `project-starts` area in `box/settings.db` holds one row per entry, keyed by the project's folder
on this computer and the entry digest. Each row has `{folder, digest, agents, kind, name, answer, at,
met, source?}`. A row without `answer` only notes what started in Full Access; nothing counts as
answered by it. When someone answers in a subfolder or another worktree, `source` keeps that path for
Review. `met` is when the answer last counted, to within a month. A row not met for a year goes, and
there are 2,000 at most. A no is the exception: it stays while its project's folder exists, and is the last
to go at the limit. Forgotten, it would let what changed since start in Full Access. A row that can't be
read counts as a no. Where it doesn't say whose it is, it keeps every project off in Full Access until the
person says yes to all that's there. An older version ignores the area and starts agents as it did. While the
answers can't be read, nothing counts as answered.

The first answer puts a row `answers` with a made-up id in the area, and the same id in
`box/project-starts.json`. If the file is there and the row isn't, or has another id, the answers were
lost, and every project asks until it's answered again. The file is written after the answer is kept, so an answer that couldn't be
saved leaves nothing in doubt.

Only the person's click writes them: `POST kuvo/project-starts` answers the app and paired computers,
and no agent's tool leads there. An answer names the digests that were shown. If one of them is no
longer there, the whole answer is refused.

`GET kuvo/project-starts/events?folder=…&session=…` follows an open conversation on the computer
doing the work. It's told as the conversation's mode changes. Only the route's `asks` decides whether the conversation shows the question. It
shares the agent's cards and never marks the session as waiting. The one POST includes every digest
on the card, including unchanged entries. After a 409 the app reads the list again and lets the
person review it. Other open sessions there see the answer on their existing streams.

Settings › Permissions follows `GET kuvo/project-starts/saved/events` on each reachable computer
while the page is open. This lists saved decisions and what started unasked (`unasked`), grouped by the folder and time of the last
answer. It reads no project files. Turn Off uses the saved digests. Review opens the same live card
for that folder. Older computers without the saved choices route still handle conversations as before.
Both streams send a first line, then only changes and removals. See [traffic](relay-traffic.md#project-questions).

## What it doesn't do

- **It doesn't follow a program further than the files its entry names.** Where a hook runs
  `npm run check`, a change to what `check` does isn't noticed. The routes say so (`followsFurther`).
- **It doesn't judge.** There's no list of trusted publishers and no scan of scripts.
- **Antigravity can't be held.** It has no way to be started without a project's things, and the
  routes say so (`holds`).
- **A change during a turn counts from the next one.** Claude Code reads its hooks again while it works, so
  one that changes in a turn can run before that turn ends.
- A skill far down that Git doesn't list isn't found. Claude Code 2.1.358 doesn't run hooks or inline
  commands of skills below its folder; older ones weren't tried.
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

**OpenCode** (`opencode_start.rs`, `opencode/held.rs`) reads a project's settings for its whole server or
not at all. So there's a second server for every held project, of the same program and with the same
database, started with project settings off (`OPENCODE_CONFIG_PROJECT_DISABLE`). It starts with the first
conversation that needs it and ends, updates and is taken up by the next box as the shared one is
(`run/agents/opencode-held`). The two never start at the same moment, as each brings their database up to date.

- The project's instructions go with Kuvo's own. Its skills, commands and agents, and what it denies or
  has asked about, are in a file for each folder, which a plugin of Kuvo's on that server gives OpenCode
  where it opens that folder. The plugin looks at each step OpenCode judges, so what the project denies
  stays denied, though Kuvo's own rules come later in OpenCode's list. A subagent's session isn't given
  the project's instructions there.
- A conversation is on one server at a time and moves between turns. `opencodeHeld` in its state says it
  was last on that one. It doesn't move while OpenCode is at work with it, or while a command it left
  running still is.
- OpenCode watches a folder it has open, and starts a plugin again as soon as it changes. So after a turn
  Kuvo closes the folder of a project that has something of its own for OpenCode (`held::close`), unless
  another conversation or a command still works there. A change then waits for the next turn, which asks.
  A folder that's open for another reason is closed after 5 minutes in which nothing happens.
- Nothing else opens a held project on the shared server (`kuvo_engine`'s `opening.rs`). OpenCode takes the
  folder from the address's `location[directory]`, then from the header, a new conversation's from its body,
  and what's asked of a conversation from that one's own folder. All of them are looked at. Reads go without
  the folder, and whatever else would open it is refused.
- What's above the project isn't read there either, nor is the person's own folder where the project is in
  it (`~/opencode.json`, `~/.opencode`). From both, the instructions, skills, commands, agents and what they
  forbid or have asked about are handed over. The person's rules are a list of their own, so no rule of the
  project takes one back. **Not handed over** from those two places: the person's tool servers, plugins,
  providers and formatters, which that project's conversations have again after the yes. An agent whose header
  has its rules in another form than one to a line isn't either, as it would then be allowed more. (What's in
  `~/.config/opencode` is on both servers as ever.)
- A Kuvo from before this doesn't know the second server. Gone back to while a turn runs there, it leaves
  that server running until a newer Kuvo takes it up.

**Codex** (`codex_start.rs`) takes a project's settings, servers and rules where it holds the folder for
trusted. By itself it notes that in the person's `config.toml` once a thread there may write. So Kuvo
says it for each thread: `projects.<folder>.trust_level`, for every folder from the repository's top
down, in the `config` of `thread/start` and `thread/resume`. What the terminal's Codex noted stays as it
is and doesn't count here, and `thread/start` asks for a read-only sandbox so nothing is noted (each turn
says its own).

- A folder that isn't trusted loses its `AGENTS.md` and agents. The first goes with Kuvo's instructions.
  The agents in `.codex/agents` are handed over with their instructions and model only. Those in the
  project's `config.toml` aren't.
- A project's `.rules` also hold what it forbids. While it's held those don't count either, and Kuvo asks
  as usual.
- When the answer changes, the thread is unloaded and resumed, as for changed limits. While a command it
  left running is at work, it goes on as it is until that ends.

**Grok Build** (`cursor_start.rs`) takes all of a project's files or none (`settingSources`), so a held
one starts without `"project"`. Kuvo's own skills reach it as an extra folder of the project's, so they'd
go too.

- The project's instructions and the rules that always apply go with Kuvo's instructions. So does a list
  of its other rules, its skills and Kuvo's, each with its file for the agent to read.
- It starts without `"plugins"` as well: the SDK's word for the person's own plugins from their account takes
  the project's too. So those are off in a held project.
- Its agents are handed over as Kuvo's are, without their servers and hooks. One with a model Grok Build
  doesn't have takes the conversation's.
- When the answer changes, its worker starts again and resumes the same agent.
- The SDK reads a project's `.cursor/sandbox.json` whichever sources it's given, and takes from it only
  what narrows the sandbox (tried with 1.6.0). So it's no entry, and counts while the project is held too.

What a held project's files say is between `<project-instructions>` marks. When a yes takes it out of
Kuvo's instructions, the conversation isn't told that it no longer holds, as the agent reads the files
itself then (`told::still`).
