# Kuvo's skills

A skill is a folder with `SKILL.md` (YAML name and description, then Markdown)
and optional supporting files. Kuvo owns its own skill store, under its
configuration directory (`config/opencode/skills` in an ordinary installation).
Marketplace saves the whole package in the main computer's signed shared
installation library. Every computer projects that package to its own store.
Other tools' global and project skill folders are not Marketplace items and are
never removed, edited, or automatically imported by Kuvo. A tool can still find
its own skills independently.

## Sharing installed skills

The v1 installation library has a 2 MiB budget for its compact JSON, including
base64 file contents, integrations and removals. Each skill still has at most
100 files and 64 KiB of content in total. The rest of the setup keeps its own
space. Signed snapshots, replicas, leadership checkpoints and work brought by
a joining computer can carry the entire library.

Members report their Marketplace revision in `marketplaceSequence` on their
`available` message, using zero before the first installation. Above the old
110 KiB limit, the main includes the library in a replica when a member reports
an earlier revision. This keeps routine lease traffic small. Older members
still receive ordinary settings and can catch up on larger libraries once
updated. An explicit Marketplace read can also request the signed snapshot.

Before handing over a larger library, the main checks that the successor
confirms the same Marketplace revision. If an automatic takeover brings
a checkpoint with a missing or older library, a computer keeps its newer
accepted copy. A removal travels as a newer revision.

## Delivery to agents

Only Kuvo's own enabled skills are delivered through vendor-specific
configuration. The switch is on the individual computer and applies to the next
turn; it does not uninstall the skill from the setup. The box keeps its
delivery copies separate from the originals:

| Agent | Delivery |
| --- | --- |
| Claude Code | Content-addressed plugin, `--plugin-dir`. |
| Codex | Extra skill roots and disabled skill paths through its app-server. |
| Cursor | A content-addressed extra workspace with `.cursor/skills`. |
| Grok | Content-addressed plugin, `--plugin-dir`. |
| Antigravity | Generated, marked copies in its managed profile's `config/skills`; existing native files are not claimed. The account profile is shared across conversations, so it reflects the computer's switch, not an individual turn's narrower permission list. |
| OpenCode | The Kuvo skill store and settings in its launch configuration; a quiet restart refreshes a changed skill generation. |

Earlier releases copied skills into Antigravity's `config/skills` without a mark, those in the
user's other tools too (Claude's synced ones), and listed them in its `.kuvo-code`. They also
listed a folder that already had the name without writing to it, so an entry isn't proof of whose
it is. A listed folder is taken for Kuvo's old copy only with the same files as its source, or, if
the source has changed or gone, with the number of files and the size the entry says, and all its
times within seconds of when the folder was made. It then moves, whole, to `retired-skills` beside
the profile, where `agy` doesn't look. Kuvo never deletes it there; moved back, it counts as the
profile's own. A folder that was edited or added to, has a link in it, has an entry that can't be
read, or is on a disk that doesn't say when folders were made stays where it is.

A skill removed in Marketplace is no longer delivered to any agent. Claude Code also leaves out
its own copy by that name: it is started with `--settings {"skillOverrides": …}` turning off the name and
`anthropic-skills:<name>` (its built-in skills and `~/.claude/skills` are found by Claude Code
itself). Its files stay where they are. Antigravity can still find a skill of its own by a removed
name (in `config/skills` or `antigravity-cli/skills` in its profile, or a project's): Kuvo knows no
documented setting of `agy` that turns off one skill, and neither moves nor changes a folder it
can't show to be its own copy. A change of the removed names starts the next turn's
Claude Code process again.

Where agents here may use any of Kuvo's skills, every agent is told one sentence with its
instructions, the same for each: the user added these skills for work like this, so use the one
that fits without being asked. Their names and descriptions are in the agent's own list.
`start_session` takes `skills` (names): each must be one of this computer's (on the computer the
session starts on), or the start is refused with the list of what is there; the task then names
them as the new session's agent knows them (`kuvo:<name>` for Claude Code, the plain name
for the others). A skill an agent loads is a step in its conversation: Claude Code's and
OpenCode's skill tools, and a read of a delivered `SKILL.md` for Grok, Cursor and Antigravity.
Codex reads a skill with a command, so it shows as that command.

The vendor APIs are not all the same. Immutable delivery copies are retained
while a holder uses them. Antigravity's native account profile is shared;
individual session permissions cannot make that profile an isolated skill
directory. Kuvo's permission and tool policies still apply to a turn.

`POST kuvo/marketplace/skills/add-to-kuvo` (feature
`marketplace.skills.add-to-kuvo`) takes `{folder}`, an absolute path to a skill
folder in another coding agent's recognized skill roots on this computer. It
reads a bounded regular-file package and installs a copy into the shared
library, refuses a name clash, and leaves the original alone. A GitHub skill's preview and its install use the same exact commit, even if the default branch moves between them. A catalog refresh that fails validation keeps the last good catalog; the cache is replaced only after the new one parses. The existing
preview/install flow also supports explicit import of folders or GitHub packages.

## The editor (Rust box, `marketplace.skills.editor`)

The client addresses the computer selected for writing/drafting, using the
ordinary paired route transport. These routes have generated Rust contracts:

- `GET kuvo/marketplace/skill-editor?skill=release-checklist` reads the
  full editable package. Omit `skill` for the new-skill slot. Fields are
  `name`, `description`, `instructions` (no front matter), and `files`
  (relative paths, sizes, and `text` for editable text only). `SKILL.md`'s
  text and size refer to the instructions body; binary entries omit text.
  A held draft is returned rather than reloading the saved skill.
- `revision` is the saved whole package revision, absent for a new skill.
  `version` identifies the editor snapshot and changes on every held edit.
  `held`, `ready`, `canUndo`, `draftState`, optional `draftAgent`,
  `model`, `runId`, and `draftWords` describe editor state. `ready` checks
  the required local fields; the separate name check gives setup-wide
  availability. `words` contains the page's labels and help, and `limits`
  supplies file/byte limits.
- `GET kuvo/marketplace/skill-name?name=release-checklist` returns `valid`,
  `available`, `words`, `takenOn` (computer names), and `unchecked`
  (computer names which could not answer). For a name unchanged on an
  existing shared skill, pass its original `skill` ID. A computer that is
  away or cannot answer never silently counts as available. Names must work
  on every computer: lowercase letters, digits and hyphens, at most 64
  characters, not reserved platform names.
- `POST kuvo/marketplace/skill-editor` takes `action`, the read
  `version`, and the original `skill` ID if editing. Every successful
  action answers with a fresh editor snapshot.
  - `update`: any of `name`, `description`, `instructions`.
  - `add-file`: relative `path`, optional `text` or base64 `data` for
    import (empty text if neither). `edit-file`: `path`, `text`.
    `rename-file`: `path`, `to`. `delete-file`: `path`. These
    affect only the held draft. Binary entries can be renamed/deleted but
    not edited as text. The package limit is 100 files including SKILL.md,
    64 KiB decoded in all. Paths must stay in the skill, be portable and
    distinct, and cannot replace SKILL.md with a supporting file.
  - `save`: optional latest `name`, `description`, `instructions`;
    saves the entire held package in one revision-checked shared mutation.
    The box writes YAML itself, preserving untouched header entries. A
    conflicting saved revision is refused (409) and does not discard the
    held draft. Creating is the same action with no original ID/revision.
    After Save, read the editor by the returned name, including after a rename.
  - `discard`: drop held work and read the saved skill again (or an empty
    new-skill slot). No file in the installed skill is changed.
  - `draft`: `request` (natural-language description or change request),
    `model` (`providerID`, `id`, optional `variant`) and optional `agent`
    (matching agent kind). The selected computer runs that model. A
    follow-up can reuse the saved selection and starts from the current
    editor text, not from the original skill. The box keeps the pre-turn
    text and creates a hidden temporary agent session in its own scratch
    folder. Only the dedicated `skill_draft` MCP tool can update the held
    draft with the current turn's capability. Tool calls replace selected
    fields; a supplied `files` list replaces text attachments while
    retaining binary ones. The agent receives no installed-skill write
    route as part of drafting. It is told to make several tool calls, not
    to save or install anything.
  - `stop` revokes the current capability and interrupts the session;
    `undo` restores the pre-turn snapshot. Both can use the current
    `runId` instead of a stream-advanced `version` while drafting.
    A stale run ID cannot stop a later turn. The draft, including updates
    before Stop, stays until Save or explicit discard.

While `draftState` is `drafting`, read again with `after=<version>`:
the box waits for a changed snapshot (or up to eight seconds). Reissue
with the new version to receive live changes. The draft state settles
to `drafted` or `stopped`. Restarting the resident keeps the draft bytes
and revokes the interrupted turn. Agent sessions are hidden from Sessions,
search and turn notices; the editor retires its own temporary sessions
after completion/Stop or recovery. On providers sharing an MCP credential,
the fresh per-turn capability is required as well. This is not a claim
that vendor agents are an isolation boundary.

## Earlier local skills

A folder in Kuvo's own skill folder from before the shared library (one from GitHub too) is
taken into the signed library by itself, once: soon after the box starts, again with backoff
while it waits for a computer or the main computer, and twice a day. Its page read does the same.
The box reads the complete package (a GitHub one's `.kuvo-source.json` becomes its source, when
it names a repository, folder and exact commit) and asks every computer about the name. A
computer with a byte-identical copy answers that it's free, and marks its own folder as the
shared one once the library reaches it; nothing is rewritten. A computer with a different copy
blocks it: neither is changed, each computer keeps its own, the list row says "Only on
<computer>", and the skill's page says which computer has a different one. A computer that is
away, or that has the name in its own Recently Deleted, holds it up too: a removal goes by name,
so a different copy kept beside a shared one would go with it, and a deleted one isn't brought
back. A computer that still keeps its own copy beside a shared one (made by an older route)
says so on its row ("<computer> uses its own version") and page. An invalid or mismatched folder
name, hidden entries other than a source record file and `.DS_Store` files, links or an
over-limit package keep it on its computer. A removed name is never taken in.

Older client routes remain available for compatibility while old clients
use them. The Marketplace's old form PATCH now writes only shared packages
through the existing shared peer mutation for older main computers; it no longer edits local
folders in place. New clients use the editor routes above.
