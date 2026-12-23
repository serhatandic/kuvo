# Kuvo's skills

A skill is a folder with `SKILL.md` (YAML name and description, then Markdown)
and optional supporting files. Kuvo owns its own skill store, under its
configuration directory (`config/opencode/skills` in an ordinary installation).
The main computer signs the installation list and each file’s name, size and digest.
Every computer keeps its own copy of the files and projects them into its skill store.
Other tools' global and project skill folders are not Marketplace items and are
never removed, edited, or automatically imported by Kuvo. A tool can still find
its own skills independently.

## Sharing installed skills

A skill, from GitHub, a folder or the editor, can have 2,000 regular files and 20 MiB
decoded in all, matching delivery to agents. The folder scanner reads up to 1 MiB
of `SKILL.md`. The remote catalog keeps its 100 files and 64 KiB limit.
Versions before 0.8.0 take 160 files and 3 MiB from GitHub and refuse a whole list
with a larger GitHub skill in it. Such a skill is therefore written with
`origin: "folder"` and its source in the additive `githubSource`, which they skip:
they keep and use it at the size they take from folders, and 0.8.0 reads it back as
one from GitHub. Revisions never cover `githubSource`, so every version computes the
same one. A main on an earlier version drops the field when it saves; the skill then
stays without its updates. Repository
metadata is bounded at 512 KiB, commit and tree replies at 8 MiB each. Only the
selected skill is fetched at the resolved commit. Listed sizes can rule out a
download early. Streamed bytes count against a single budget. A partial tree,
unsupported entry or size mismatch fails the import. Install uses the previewed
bytes. The cache keeps at most 12 previews for 15 minutes and evicts older
previews above 8 MiB plus 1 KiB of padding. A larger local preview stays alone.

### Storage and transfer

The v1 Marketplace document retains its 4.25 MiB compact JSON budget for metadata,
integrations and removals. In a document with `skillFiles: 1`, each file keeps
`path`, `sha256` and `data`. Inline data is base64. A file reference uses
`@<decimal byte count>` outside that alphabet. Its bytes are in
`box/marketplace/skill-files-v1/<sha256>`. Revisions and projection markers
still use the original inline representation. Identical files share one copy.

The main or standalone writer converts inline data during its background skill
check or next save. Each blob is verified and written atomically before the
revision changes. Readers accept both representations. A member that already
has the inline package can populate its own files without downloading them.
After a successful commit each side retires digests absent from the new list.
The existing Recently Deleted archive remains available for restore.
At startup, before accepting transfers, the resident locks the shared
and standalone installation lists and removes unused files from interrupted
transfers. It keeps digests in either list, including skills held for later
adoption. It skips the pass during enrollment and when the lists are
incomplete or unreadable. A missing or corrupt file blocks acceptance
of the new snapshot, so the prior installation stays available.

Ordinary signed replicas announce only `marketplaceHead` for these revisions.
A member behind the head asks for a signed installation snapshot, naming the
digests it has for the other Marketplace fields, whole skills and groups of
16 file references. The response can reuse each by digest. The member checks the
signer, setup and epoch, resolves the references, fetches missing content and
checks the snapshot again before committing. The main serves only files in the
current list. Forwarded edits first ask the main which digests it has, then send
missing content and a revision-checked mutation. Both directions use the
Marketplace peer acts over Work Queue multipart mail with Library’s 3 MiB
byte pages. Groups concatenate distinct files in digest order. The receiver checks
offsets, length, page stream digest and individual file digests.

### Released computers

Some earlier computers check in without a `marketplaceSequence`. While one is present,
the main includes a compatible inline copy in signed replicas if it fits the 110 KiB
budget. Updated members keep that signed copy to pass on while the main is away.
They still follow `marketplaceHead` and verify the full library before switching.
A computer already at the current revision can confirm that without receiving any
skill bytes, so it can show a local integration sign-in.

A beta.67 member advertises `largeSkills` but lacks `skillFiles`. When behind,
it receives a signed inline v1 copy with apps, removals and skill packages that
fit its limits (64 KiB and 100 files for local skills, 3 MiB and 160 files for
GitHub skills, subject to the old combined budget). Other skills are absent.
The additive `fileSkillsLeftOut` lists their names. Beta.67 ignores it, so it
can report the revision as current. After updating, the member reports the
preceding revision and asks for the missing skills. Old readers require a
whole inline copy when catching up. The file delta protocol operates between
updated computers. A beta.67 main can take old-size inline saves. Larger
local saves wait for the main to update.

Leadership checkpoints keep the earlier bounded inline copy with
`skillsLeftOut` for even older readers. A planned transfer requires a successor
that confirms the revision and understands separate files. Before confirming
a handover, a member verifies the referenced files and checks its copy against
the highest signed Marketplace revision announced in the current epoch.
An older announcement cannot lower that revision.

For automatic takeover, a complete member can claim immediately. Others
give it up to two minutes from their first chance to claim the expired term.
Then they can claim with their local copy. An existing grant takes effect
immediately. A missing file leaves the whole skill out of the compatibility
checkpoint, with its name in `skillsLeftOut`. The new main keeps the local
manifest for repair. A pending unlink is discarded if the successor lacks
a complete copy. A member returning with a higher revision keeps it when
it sees the older checkpoint. Only the current main serves signed snapshots.

The relay lease carries no Marketplace revision, so this check cannot detect
a save the member never heard about. A writer converting
separate files to inline data marks the copy with `inlineSkillFiles: true`.
Its omission list is authoritative. A missing name can be the old name of
a renamed skill, even without a removal record. Released readers ignore the
marker and drop it on save. For those saves, members check file counts and
decoded lengths against the writer’s limits and keep packages it could not
read. An unmarked list that includes a larger GitHub package establishes
support for 160 files and 3 MiB on that source. Otherwise the writer may
predate that change, so members preserve GitHub packages beyond 100 files
or 64 KiB. Members offer kept packages back through `adopt-skill` when the
main can take them again.

When a standalone computer joins, its enrollment carries the bounded inline copy.
Packages left out stay on the joining computer for the same adoption path.

## What a pasted text leads to

`POST kuvo/marketplace/look` (feature `marketplace.look`) takes any text and says what it is: a
skill in full, several to choose from, a service, a command, nothing there with what would work,
or words to search for. It understands a repository, a folder or file in one, a ZIP, a person or
organization on GitHub, any other web page, an `npx skills add` line, and a folder or ZIP on this
computer (`~` too). A page is read as text: Kuvo looks in it for a line that adds a skill, then
for links to repositories, and follows at most three steps and six repositories in 45 seconds.
`trail` says how it got there.

A repository's branch and commit come from Git's own ref listing and its files from one request
for the whole tree, so one look costs one request of GitHub's hourly allowance; each `SKILL.md` is
read as a raw file, which costs none. Copies of one skill in several agents' folders count once.
Nothing else is downloaded until someone adds it: an offer's `add` names the commit and folder,
and `look/add` fetches exactly those. When a folder is over the limit, Kuvo looks in
the repository's `README` for a link to the author's own ZIP of that skill in a GitHub
release, takes that instead, and `note` says so.

An offer says what it is in this setup: `installed` when it's here already, or `as` with a free
name when another skill has its name. Adding never replaces a skill.

The list answer's `page` has the rows as they are drawn: Yours, with what needs someone first, and
Browse. `late` says what of it isn't confirmed; nothing is offered to add until it is. A maker's
picture is fetched once by the box and served from `makers/:owner`, so no client asks GitHub.

When GitHub's allowance is used up, `look` answers `wait` with `until`, and that computer keeps the
text in `run/marketplace-waits.json`. It looks again 30 seconds after that time, tells the person
once with a notice that opens the text (`look:<text>`), and never adds anything. Its row (`wait`)
comes first among Yours' skills until someone looks at the text or stops it (`look/stop`). A look
that fails for another reason is tried again after 5 minutes, then up to an hour apart, for three
days.

A skill's or an integration's own answer has `about` for its page: what's inside, where it came
from, where it runs, and what needs the person, each in words a client shows as they are.

## Proposed in a chat

Every agent has `skill_read` and `skill_propose`. Neither saves. A proposal is a record on the
conversation's computer (`kuvo_services::proposals`), shown as a card in that conversation. It
survives a restart, doesn't expire and doesn't hold up the agent. The agent hears the answer as a
message in the same conversation.

Only the person's answer to the card saves (`POST kuvo/sessions/:id/asks/:ask`). That route refuses
agents, whatever their approval mode. The save goes through the skill editor's own path, so name
checks, sharing and older skills behave the same. Changing someone else's skill makes it the
person's own copy, and its updates stop.

The card is drawn from how the skill is now, never from how it was when proposed. Its `version`
covers both the proposal and the skill, so an answer to anything older is refused and the card is
drawn again. Proposing the same skill again in that conversation replaces the open card.

The store knows nothing about skills. Another kind of thing registers its own
`ProposalKind`: `view` says what would change now, `apply` carries out a yes, and `undo` takes back
what was done at once (`Proposals::done_at_once`). Bots do both: see `bots-by-agents.md`.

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

Kuvo stops delivering a skill removed in Marketplace. It starts Claude Code with
`--settings` and sets `skillOverrides` to `off` for both the plain name and
`anthropic-skills:<name>`. The plain copy in `~/.claude/skills` disappears
from the command list. A separate plugin that the user enabled can still
list the command. Claude Code 2.1.353 manages those skills together, so
Kuvo leaves that plugin and its other commands enabled. The files stay in place.
Antigravity can still find a separate copy by that name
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
    not edited as text. The package limit is 2,000 files including SKILL.md,
    20 MiB decoded in all. Paths must stay in the skill, be portable and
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
