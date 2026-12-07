# Kuvo's skills

A skill is a folder with `SKILL.md` (YAML name and description, then Markdown)
and optional supporting files. Kuvo owns its own skill store, under its
configuration directory (`config/opencode/skills` in an ordinary installation).
Marketplace saves the whole package in the main computer's signed shared
installation library. Every computer projects that package to its own store.
Other tools' global and project skill folders are not Marketplace items and are
never removed, edited, or automatically imported by Kuvo. A tool can still find
its own skills independently.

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

On the first detail/editor read of an earlier Kuvo-created folder, the box
reads the complete package and checks the other computers. Matching copies
are adopted into the signed library, with the files kept in place and a
projection marker added only after the library holds the verified bytes.
The next read uses that single shared record. A different copy using the
same name, unavailable peer, invalid or mismatched folder name, hidden
files (including old incomplete GitHub provenance), linked/unsupported
files or over-limit package prevents automatic adoption. Neither the
original nor the conflicting copy is edited. An import from GitHub with
source metadata stays read-only; a user can explicitly add a new copy.

Older client routes remain available for compatibility while old clients
use them. The Marketplace's old form PATCH now writes only shared packages
through the existing shared peer mutation for older main computers; it no longer edits local
folders in place. New clients use the editor routes above.
