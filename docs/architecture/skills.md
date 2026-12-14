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

GitHub imports can have 160 regular files and 3 MiB of decoded content,
including up to 1 MiB for `SKILL.md` (the folder scanner's limit). The editor,
catalog and local imports keep their 100 files and 64 KiB limit. GitHub repository
metadata is bounded at 512 KiB, commit and tree replies at 8 MiB each. Only the
selected skill is fetched at the resolved commit. Listed sizes can rule out a
download early. Streamed bytes count against a single budget even if sizes are
missing or understated. A partial tree or unsupported entry fails the import.
Files with a listed size must match it. An install uses the previewed bytes.
The in-memory cache holds at most 12 previews for up to 15 minutes, evicting
the oldest first above 8 MiB plus 1 KiB for per-file base64 padding.

The signed v1 installation library has 4.25 MiB for compact JSON including
base64 file contents, paths, hashes, integrations and removal records. A 3 MiB
package needs about 4 MiB before metadata. A full library may need space freed
before another skill fits. A failed save keeps the previous revision. Signed
snapshots encode the JSON again, and peer mail encodes that envelope once more.
The library uses at most 5,941,932 bytes of the 6,000,000-byte mail payload
before envelope fields (200 parts of 40,000 base64 characters). The original
512 KiB budget for unrelated signed data stays separate. Joining work uses
the larger allowance only on the work path, never for credentials.

Members report `marketplaceSequence` (zero before the first installation)
and `largeSkills: true` on availability and handover confirmation. Above
110 KiB or beyond the old per-skill limits the main includes the library in
a signed replica only for a member behind it. A library exceeding 2 MiB or
the old per-skill limits requires the large-skills flag, also on explicit
snapshot requests. Before forwarding a large installation or restore, a member
asks the main for `large-skills` support.

A released version takes a library missing from a checkpoint as an empty one: it
removes its skill folders and the integration sign-ins only it has. It can't read
any of a library with one larger skill in it. So every copy such a version could
see is made for it (`marketplace_data::for_older_computers`): the same revision,
without the larger skills, which `skillsLeftOut` names. Released versions ignore that
field. The copy goes in

- every leadership checkpoint, whoever leads. If the rest is still over an older
  computer's 512 KiB document limit, it refuses the checkpoint and keeps what it has;
- an ordinary replica to a computer that is older, away or hasn't said what it
  reads, up to 110 KiB. Over that the library is left out and the other settings go;
- the replica a member keeps to pass on while the main is away. One with
  larger skills is never kept for that (`document::cached`).

An updated computer settles the library apart from the other settings
(`Link::take_marketplace`), so a missing, older or partial one never replaces its own
nor holds up the rest. It takes a newer one, and keeps the larger skills that list
lacks without a removal record. While it has only a partial copy it reports the
revision before it, so the main sends the whole one.

Skills kept this way while an older version leads go back by themselves: in a new
revision if their computer leads next (`share_kept_marketplace`), or through
`adopt-skill` once the main has updated (`return_kept_skills`). Until then they are
missing on the main and can't be changed or removed from a member.

A planned handover requires the successor to read larger skills and confirm the
whole library first. An automatic takeover doesn't wait for that. A removal travels
as a newer revision with its record.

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

In Antigravity's `config/skills`, Kuvo keeps the delivery stamp (`.kuvo-delivered-skill`)
and records the files it wrote in `.kuvo-delivered-files.json`. Updates and removals take
back only files that still match their recorded fingerprints. Added files, edits and links
stay in place. Kuvo removes a folder only when empty. For an older stamp alone, Kuvo can
reconstruct the list only if the delivered files still match the complete stamp.

Earlier releases copied skills there
without a mark and listed them in its `.kuvo-code`, but listed a folder that already had the name
in the same way. So neither an entry there nor the same files as its source shows whose a folder
is. Unmarked folders and that record are never marked, moved, changed or removed. Where one has
the name of a skill Kuvo delivers, Kuvo's goes beside it under another (`<name>-kuvo-2`). Copies
from those releases therefore stay, and `agy` still lists them, until the user removes them.

A skill removed in Marketplace is no longer delivered to any agent. Claude Code also leaves out
its own copy by that name: it is started with `--settings {"skillOverrides": …}` turning off the name and
`anthropic-skills:<name>` (its built-in skills and `~/.claude/skills` are found by Claude Code
itself). Its files stay where they are. Antigravity can still find a separate copy by that name
(an unmarked one in its profile, or a project's): Google documents no setting that turns off one
skill. A change of the removed names starts the next turn's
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
away, or that has the name in its own Recently Deleted, holds it up too: on an older version a
removal goes by name, so a different copy kept beside a shared one would go with it, and a deleted
one isn't brought back. A computer that still keeps its own copy beside a shared one (made by an older route)
says so on its row ("<computer> uses its own version") and page. An invalid or mismatched folder
name, hidden entries other than a source record file and `.DS_Store` files, links or an
over-limit package keep it on its computer. A removed name is never taken in.

Removing a shared skill moves each computer's copy of it to Recently Deleted. The copies are the
folders with Kuvo's marker (`.kuvo-marketplace.json`), which an edited copy keeps. A folder by that
name without the marker is the computer's own: it stays, is listed as "Only on <computer>", is left
out of that computer's `removed-skills.json` so its agents still have it, and isn't shared. Deleting
it goes to that computer's Recently Deleted with no setup-wide record, so restoring it brings it
back there alone. A removal whose record has no `managed` (a skill that was never shared, or a
built-in one) says nothing about whose copy is whose, and still goes by name on every computer.

A restore sends files only when both the archive and the matching removal identify a shared skill.
An archive without that scope stays local. The move record keeps its original folder and a local
deletion uses an empty key. Older entries with no record return under their folder name.
Before moving a local folder back, Kuvo puts a hidden `.kuvo-local-skill` file inside it.
The marker moves with the folder. Even earlier importers refuse to share a package containing
an unknown hidden file. A restore cannot put the folder inside another skill.

When the shared skill comes back, a computer uses the shared revision. It keeps its own archive
in Recently Deleted if the shared entry is missing or its files differ from both the restored
package and the revision it last installed. This also protects edits on a computer that missed
the removal while offline. Updates keep the restore key so those computers can still identify
the restore and show saved conflicts. The revision on a restored skill’s Marketplace card combines
the package revision with that key. A delete must match the card’s revision, even when a restore
brought back exactly the same bytes.

Older client routes remain available for compatibility while old clients
use them. The Marketplace's old form PATCH now writes only shared packages
through the existing shared peer mutation for older main computers; it no longer edits local
folders in place. New clients use the editor routes above.
