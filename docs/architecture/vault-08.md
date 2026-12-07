# Vault in 0.8

## Computer-held key

Rust computers advertise `vault.system-key`. For this feature the app does not
call `POST kuvo/vault/key` (the legacy route refuses to export a system-held
key). Add the first item directly with `POST kuvo/vault/items`: the answer
contains `item`, not `key`. Existing authenticated client proof requirements
still apply; do not use an agent's tool connection for client actions.

`GET kuvo/vault` returns `state`, `items` and `grants`. When
`state.made` is false and `state.locked` is false, allow adding the first
item. A made vault opens automatically after a restart. If a legacy vault is
locked, supply its old key once to `POST kuvo/vault/unlock` (`{key}`).
If the old key is unavailable, show that the saved items remain intact but
cannot be read yet. A safe store failure refuses a mutation rather than keeping
an unprotected key. No new unlock key is handed to a client.

The existing wrapped file format stays unchanged on machines, and a desktop
Mac's existing Keychain-backed vault stays readable via Kuvo Helper. The old
key route and the optional item-answer key field remain in the shared schema
for earlier versions.

Where the key is kept depends on what a box running in the background can
rely on:

- A Mac with Kuvo Helper: the Helper's Keychain (a stable, signed program).
- Windows: the current account's DPAPI.
- Linux, and a Mac without Kuvo Helper: a new vault's key goes in
  `box/vault/unlock.key`, 0600 in the 0700 vault folder, owned by the box's
  account. The box refuses the file, and says why, if its owner or permissions
  change, it's a link, or it has a second name (a hard link, readable wherever
  that name is): the vault stays locked and unchanged until that link is
  deleted. Kuvo never makes one itself: the key file is moved into place, never
  linked, and a draft an earlier version left linked to it is cleared. Such a box is started at boot (cron), outside any
  login session: it has no Secret Service or session bus, and on a Mac its
  default keychain is the System keychain. `kuvo-box` is ad-hoc signed and
  changes with each update, so a Keychain item it made would ask the user
  again after every one. A session keyring would leave the vault locked after
  a reboot until someone signs in.
- A vault whose key an earlier version put in the Keychain or the Secret
  Service keeps opening from there. Nothing is moved; if that store can't be
  reached the vault stays locked and unchanged, and `state.lockedWhy` says why.

A legacy key supplied once is kept the same way, only after it authenticates
the unchanged wrapped key. `state.keyKept` is `keychain`, `safe-store` or
`file` (with `keyAccount`, the account that alone can read it); Settings ›
Vault says it in words. The file is no weaker than the trust boundary below:
anything running as the account could already read the account's other
secrets (security.md, gap 28). It isn't in Kuvo's backups (the vault never
is), but a whole-disk or home-folder backup holds it beside the vault. An
earlier version doesn't read the file: going back one leaves such a vault
locked, its items kept, until this version is back. A key file that doesn't
open `key.json` never hides the safe store's key; an older key given once
takes its place.

A healthy empty vault may be created during backup import, after the recovery
key authenticates the archive. Uninstall that retains the computer's home
must keep its vault readable. Full removal of the external system-store entry
needs to follow the explicit home-removal path.

Kuvo treats the computer's user account as the trust boundary. A website
sign-in kept for signing in only and an SSH private key never reach an agent,
its model, its environment or its working files: Kuvo fills the one and signs
with the other. An API key, a file, a note, or a sign-in the person didn't
keep for signing in only, reaches the one command an allowed agent runs with
`vault_run` (below), and that agent can read it. Processes running under the
same user account are not isolated from one another, so Kuvo cannot protect
against a deliberately misbehaving same-user process accessing that account's
data or other processes.

## Bring 0.7's saved website sign-ins over

Only the authenticated local app on the Mac where the old sign-ins were saved
receives this offer and can act on it. Read
`GET kuvo/box/rehome`. When `state: "done"`, `way: "move"` and
`owed` includes `"passwords"`, offer the import. Explain before starting
that macOS may ask to allow Kuvo to read the old Keychain entries. Start it
with `POST kuvo/box/rehome`, body `{"signIns": true}` from the authenticated
local app. A new run responds 202; an already-running run responds 200.
`signInsWaiting` is a metadata-only count of old passwords when known (an
older helper may not provide it), and
`signInsDismissed: true` hides the offer. Set or clear that preference with
`POST kuvo/box/rehome` and `{signInsDismissed: true}` or `{signInsDismissed: false}`.
Poll the status while `signIns.state` is `"asking"`; `signIns.total` and
`signIns.processed` count the sign-ins when known. On `"done"` or
`"failed"` use `signIns.added`, `signIns.kept` and `signIns.message`
when present. `signIns.skipped` lists `{site, username?, why}` for entries
left behind, and `signIns.failure: "denied"` distinguishes a Keychain denial
from other failures. The currently registered helper is preferred for reading
passwords only if it has the original app’s signing identifier; an older
helper that cannot identify the denial leaves that field absent. An entry that cannot be verified in the vault remains in the
older Keychain; no silent loss. Refresh the vault after the import.

## Setup-wide list and computer-local copies

`vault.copies` means the authenticated client's `GET kuvo/vault` returns the
main computer's accepted list, through whichever computer the client reaches.
New fields on an item are optional for older computers:

- `origin`: public key of the computer where it was first saved.
- `onlyOnComputer`: public key of the computer that alone holds its secret;
  absent for a shared item.
- `availableHere`: whether this computer has the accepted local value.
  False can mean an item is only on another computer or this computer has
  not received its copy yet.
- `onlyOnComputerName` and `onlyOnComputerAway`: the name of the holding
  computer and whether it is away, when known.

Add and edit use the existing item routes; supply `onlyHere: true` to keep
its value only on the computer receiving the request, or `false` for all
computers (the default on Add). The list includes local-only metadata, not
the values from a different computer. For editing/showing a local-only
item, reach its `onlyOnComputer`; do not ask the client to transfer the
secret. Removing an item removes it from the accepted list and retires
the local copies as computers reconnect. A computer added later asks for
the accepted copies. Shared values are received over authenticated encrypted
peer mail and sealed with the receiver's vault key; the signed setup
catalogue carries metadata and permissions only.

### What a value travels in between computers (#5588)

A saved value goes between your computers only as a vault copy, sealed twice:

- **On the way.** The computer that has the value sends it as peer mail to one other computer
  (`Fleet::send`, `box/crates/kuvo_services/src/vault/copies.rs`: a `copy` message in 24 KB parts,
  answering a `want` that only a setup member the signed catalogue shares the item with can make).
  Each part is sealed by `Envelope::seal` (`box/crates/kuvo_wire/src/mail.rs`) with
  `Noise_K_25519_AESGCM_SHA256` (`box/crates/kuvo_wire/src/noise.rs`, prologue
  `kuvo-link mail v1`): from the sender's computer key to the receiver's, so only that computer
  opens it and it knows who sent it (`box/crates/kuvo_peers/src/relay.rs`, `Command::Mail`). The
  relay carries the sealed bytes and can't read them. A change made from another computer to an
  item one computer alone keeps (`change_on_holder`) and an integration token sent to one computer
  (`send_token`) ride the same lane.
- **At rest.** The receiver seals the value in its own vault with its own vault key
  (`install_fleet_copy`, `store_copies.rs`; AES-256-GCM, `crypto.rs`). The signed setup catalogue
  carries names, sites and permissions, never values.

The app reaches another computer's box through the relay over a Noise IK session
(`Noise_IK_25519_AESGCM_SHA256`, `box/crates/kuvo_peers/src/session.rs`), paired to that computer.
Until #5588 a value shown from another computer's Vault page came back inside that session:
encrypted on the way, but in the clear at the other end. Now `GET kuvo/vault/items/:id/values`
answers only the app on its own computer (`Caller::Local` over its loopback line, or its vault
socket) and refuses a caller over the relay or SSH with a 403 and a plain reason; no other route
returns a value to another computer. A box serving its Vault page to another computer's app marks
a shared item's `shows` with `local: true`: the app reads it from the box on its own computer,
which keeps its own copy. An item kept only on the computer serving the page has no `shows` there
and its field's `line` says it's shown only in Kuvo on that computer; one kept only on another
computer has none anywhere else, and its `line` says so. The app reads any value on a page from another
computer's box from its own computer, whether or not that box says `local`, so an older box on the
other side (beta.60, beta.61) isn't asked for one either; an older app reading a newer box gets the
refusal. A value Show read is never sent back with Save (it goes as unchanged). Copies between
versions are unchanged.

### Showing a value in the app (#5588)

`shows.reason` is what the system's check says it's for ("show the password for Stripe"). Before
the app reads a kept value it asks that check: Touch ID, an Apple Watch or the Mac's password
(LocalAuthentication), or Windows Hello where it's set up. One approval is good for five minutes
in that app and ends when the screen locks or the app quits. Cancelled or failed, nothing is
read or shown and nothing is said; a check that can't ask at all says one quiet line. Where the
computer has no such check (Linux, a Windows PC without Hello, a Mac without a password), the
value is read as it would be without one. Adding or changing an item without showing its old
value, a bot's use of an item, and a sign-in filled in the browser ask nothing. The check is the
app's (`gpui/kuvo/src/confirm_you.rs`, `SeeValues`); tests stand in for it.

A computer can use its last received copy while offline. Setup-wide edits
need the current main and supported setup members; show the route's
explanation rather than silently saving a divergent list. If a change was
accepted but its local copy is still being kept, refresh the list rather
than repeating Add. If an older vault is locked, its one-time key is needed
before bringing its items over. Older separate items with duplicate names
are both kept; the non-main copy takes a suffix with its computer name,
with the rename recorded in its activity.

The existing grant route still accepts `item`, `who`, and `how`. A shared
project grant has a `computer` key in its returned metadata, so equal-looking
folder paths on different computers aren't the same grant. `who.computerName`
provides its display name when known. The receiving
computer identifies the project grant's computer. Existing integration
connection credentials remain computer-local (they are not vault-list
items to replicate). One exception rides the same encrypted peer mail without
entering the catalogue: a Marketplace token pasted on one computer for another
(`marketplace.token-copies`, [the sign-in doc](marketplace-sign-in.md)). Its
`token` message goes to that one computer, which checks it with the service, seals
it as its own credential and answers; it is never kept by the sender. The Vault page
lists every integration credential each computer keeps (`GET kuvo/marketplace/tokens`,
#5638) in its own Integration Tokens card, one row per integration per computer, value
hidden, opening the integration in Integrations: the Vault neither changes nor deletes
them, so Integrations stays the one place to manage them.

## Vault settings page

`GET kuvo/settings/vault` uses the existing settings-page description. Since
#5656 the `items` list holds every kind, A–Z: each row names its kind's `icon`
and `filter`, a quiet `line`, and `tags` for what isn't the default (Asks first,
a bot or a count of bots, Only on a computer). The list says its `count`,
`search` and `filters` from about ten and eight items, and `emptyActions` while
empty. Its `add` is a `menu` of each kind's sheet (each with a `who` choice of My
Bots, Only Some by their faces in `many`, or Nobody for Now, sent with the add
as its `who`), then the app's own import sheet (`sheet: vault-import`). Integration
tokens are one `folded` list. Asks and paused bots are in Waiting for You, each
with the bot's `face`; a bot's `vault_ask` may name the `kind` and `name` it
wants (`wantKind`, `wantName` on the ask), and its Give… is that kind's add
sheet with the name filled in and only that bot chosen. The Backup row and the
import and restore steps (`vault-backup`, `vault-restore`, `vault-import`) are
offered only to the app on the same computer. Give… on a conversation's ask, or
a bot the page doesn't list, chooses nobody more and gives it once to the one
that asked; a bot not among those chosen isn't given it. A page from an older box
keeps its older shape (Website Sign-ins, SSH Keys, Other Saved Items), which the
app still draws.

The page's foot says where the Vault (or its key) is kept, in each system's own
words (the Keychain on a Mac, Windows' protection for the account, the keyring on
Linux), and that bots never see SSH private keys or sign-in-only passwords but
can read the keys, files and notes they may use. What it doesn't say: any program
running as you on a computer may reach what you can, the Vault's key included;
the Vault keeps values from bots and other people, not from your own account.

The page describes the holding
computer and names the reason an action is unavailable when the item lives
elsewhere. The `who` form includes the item's `paused` switch; Add and Edit
include `onlyHere`. The SSH Add form offers `keySource: "paste"` or
`"generate"`; a pasted key can be checked without creating the item. Use
these descriptions and their actions rather than inferring permission or
copy state in the client.

## Agent browser sign-ins and their ask cards

`vault.browser-fill` identifies a computer whose own browser can fill a
website sign-in. Agents name an item (or let the browser pick an allowed
one) in `browser_sign_in`; the resident verifies the live call and current
site, retrieves the value internally and fills the nominated fields. Raw
`POST kuvo/vault/fill` is a compatibility endpoint for the authenticated
local browser only, not an agent API. A request from another site is
refused and recorded. A user decision made while the page changes cannot
cause the password to be filled into the new page.

`vault.browser-asks` adds the live card flow to `GET kuvo/asks` and its
events stream. A sign-in card's `savedItems` is a list of `{id, name,
username?, changed}` with suitable locally available sign-ins; no values.
The old `saved` field is retained for earlier computers. Use
`POST kuvo/asks/:id` with `{answer:"signIn", savedId, savedChanged}` for an
explicit choice. A changed or deleted choice is refused; refresh the card.
For credentials typed into a sign-in card use the existing `username`
and `password` fields. When `offersToSave` is true, an affirmative
`save: true` makes a website sign-in through the vault; optional
`saveName` names it, `saveOnlyHere: true` restricts its copies. Do not
send `save: true` without the user's consent. Never-save sites and the
browser's offer-to-save setting apply to this actual origin. The route's
response contains no values; its answer goes only to the waiting browser.

A card can disappear while the user answers. A claimed answer is not
delivered to a different or closed browser. If the user explicitly saved
a sign-in but the page closed during that durable change, the sign-in
stays saved and the response says the browser is no longer waiting.

## SSH keys

`vault.ssh-keys` supports adding and changing SSH private keys on every
computer. Add a key with `POST kuvo/vault/items` and `{kind:"key", name,
values:{private_key: <multiline pasted text>}}`, or generate one with
`{kind:"key", name, generate:"ed25519"}`. A patch accepts the same two
alternatives; do not send both. Pasted text retains its original line
breaks. Ed25519, RSA and ECDSA private keys are supported; encrypted and
unsupported keys return a plain refusal. `item.sshPublicKey` is the
OpenSSH public key, safe to display and copy. The private key follows the
same encrypted-copy and `onlyHere` rules as every other vault item.

`vault.ssh-key-check` supplies optional item metadata alongside the public
key: `sshKeyType` (Ed25519, RSA or ECDSA), `sshKeyBits` and
`sshFingerprint` (the OpenSSH SHA256 fingerprint, including its
`SHA256:` prefix). The fields are derived from the public key even on a
computer without the private copy. They are absent on other vault items.
Before Add or Edit, an authenticated client can call
`POST kuvo/vault/ssh-key/check` with `{privateKey: <pasted multiline text>}`.
Its 200 response contains those three fields; a 400 returns `{message}`
with the plain reason (including advice about passphrases where relevant).
This uses the same private-key parser as Add, does not save the private key
or create a vault, and does not require an unlocked vault.

`vault.ssh-agent` and `state.sshAgent: true` mean that a computer can
serve SSH signatures to its agents. Native Windows can add and edit keys,
but returns `sshAgent: false` and `sshAgentReason` (SSH-agent use is not
available there yet). Mac, Linux and WSL holders get a stable private
socket in `SSH_AUTH_SOCK`, removed when the holder ends. A long macOS
socket path uses Kuvo's private short run directory in the system temporary
folder. If a Linux/WSL run path cannot hold a Unix socket, `sshAgent` is false
with the reason; Kuvo does not write outside its own folders. No private key file or plaintext is supplied to an agent.

Dedicated conversation holders (Claude and Cursor) have exact attribution.
Codex threads get separate socket paths in native thread start/resume shell
configuration. OpenCode's shared server has no supported per-session shell
environment setting; shared holders (including Grok and Antigravity) cannot prove conversation
identity even with one active turn, since an idle conversation may have left
a command running. A single active root can be recorded as a hint, never as
a scoped authorization. An ambiguous holder
may sign only where a grant does not need conversation identity. The
activity records the holder and any known conversation. An SSH client
receives SSH's standard refusal; the vault activity and `vault_items` give
the plain reason for scoped keys.

## Permissions, Pause and activity

`vault.grants-default` means a newly added website sign-in or SSH key has
`{who:{bots:true}, how:"own"}` (My bots may use it); with `vault.run` an API
key, file or note added from then on has it too, unless Add says `who`. Older
imported items keep their existing permissions; backup restores still require
approval. `state.agents` stays true. Agents have `vault_items`, `vault_ask`
and, with `vault.run`, `vault_run`.

The `POST kuvo/vault/grants` body accepts `{item, who, how}` with `who`
one of `{bots:true}`, `{bot:<id>}`, `{project:<absolute folder>}` or the
older `{everyone:true}`; `how` is `"own"`, `"ask"`, or null to remove.
For the first rule when switching to Only these bots/projects send
`replaceScope:true` with a specific bot or project grant: the broad grants
are retired atomically. Further specific grants need no `replaceScope`.
A matching bot/project Ask takes precedence over a broader Own and over
another matching scoped Own. One user's explicit once approval is still
valid for its intended use. A key with the default grant can work from an
ambiguous shared holder; a scoped-only key or one requiring an attributed
Ask fails closed if its conversation cannot be identified.

`vault.pause-setup` adds `POST kuvo/vault/pause` with `{paused:bool,
item?:id, bot?:id}`; omit both selectors for all agents, or provide exactly
one. Pause follows the same setup-wide catalogue as permissions. A local-only
item is paused where it lives. `state.pausedItems` maps paused item IDs to
plain reasons; `state.paused` and `state.pausedBots` retain their previous
meaning. An offline computer can still use the item until it reconnects and
receives the Pause. A local automatic safety pause is cleared only by an
explicit resume for that same target.

`vault.activity-merged`: `GET kuvo/vault/activity` with the existing item,
bot, session, before and limit filters returns `{entries, notes?}`. Each
entry has `computerKey` (ID) and `computer` (name), optional `ambiguous:true` for a
shared SSH holder, and otherwise the existing activity
fields (`holder` for SSH). The box reads each computer's own journal, merges
newest first and applies the page limit. It does not replicate the journals.
If a computer does not reply, show its quiet note alongside the entries. The
existing exclusive timestamp `before` cursor is unchanged (equal timestamps
at a page boundary can require a wider page).
The app neither picks a computer for history nor merges anything itself.

## Browser panel: your own password prompts

`vault.browser-password-prompts` enables these events and actions on the existing `kuvo/browser/view` WebSocket. The authenticated app's open view receives them on its own socket only. Never show them as agent ask cards or send them to an agent. `targetId` is the viewed page, `id` is an opaque one-time prompt identifier (not a vault item identifier).

| Event | `params` | Client state |
|---|---|---|
| `Kuvo.passwordOffer` | `{targetId,id,site,items:[{id,name,username?,changed}]}` | "Use a saved password?" Show these choices only. |
| `Kuvo.passwordSaveOffer` | `{targetId,id,site,username?,computer?}` | "Save this password?" A confirmed user-submitted sign-in; the password is never in the event. `computer` names the computer running the browser. |
| `Kuvo.passwordPromptClosed` | `{targetId,id}` | Remove that prompt (answered, dismissed, expired, changed or closed). |

Send normal view commands with an `id` for a reply:

- `Kuvo.passwordUse` with `{targetId,promptId,itemId,changed}`. Send the offered item's exact identifier and change stamp. Fills the still-current form; does not submit it. Success is `{}`; an error is a plain reason. No bot/project grant is needed for your own choice, but an item-specific Pause still applies.
- `Kuvo.passwordSave` with `{targetId,promptId,name?,onlyHere?}`. Sending this is consent to save. Defaults to the website's name and copies on all trusted computers; `onlyHere:true` keeps it on this computer. Success is `{item: <public vault item>}`; no password is supplied by the client or returned. Uses the same durable setup-wide vault add as Settings.
- `Kuvo.passwordDismiss` with `{targetId,promptId}` closes the prompt without filling or saving. With `never:true` on a live save offer it also sets the existing browser never-save setting for the original site. Do not send a password in any password prompt action.

All prompts expire after two minutes, and belong to the current authenticated view connection. Closing the view, switching tabs, explicit navigation, or restarting clears them. A save offer can survive the page navigation caused by the submitted sign-in on that same viewed tab. A use offer is bound to the precise document, the original site/origin and the form fields; if any have changed, the action is refused. A stale or replayed answer is refused. Choose a unique item name before saving; a refused save also consumes the one-time offer. If a connection closes during an explicitly approved durable save, the item may already be saved; check the vault before retrying.

The first implementation supports a single visible current-password field in a top-level native same-origin POST sign-in form on HTTPS (or the local test site). It offers to save only text typed/pasted into an initially empty password by this viewer, after a trusted native submit; it does not inspect a password previously filled by a bot, browser, site or another viewer. Custom/iframe/ambiguous forms, cross-origin submits and edits whose exact manual input cannot be verified are not offered for save/use. The password candidate stays only in short-lived memory, never in a prompt or log.

### Vault screen descriptions

SSH rows have a `copy-public-key` action with `copies` containing the public key, including when the holding computer is away. The unavailable mutation actions carry the away explanation; the row line does not repeat it.

The SSH `private_key` field alone has `checkSecret: true`: send its actual text to the settings form check on the same authenticated computer, not bullets or a separate key-check request. Never send other secret fields unmasked in a check. The result contains only field words, not the private key.

The local app's `kuvo/box/rehome` replies optionally carry `signInsCard` with `state`, `group`, `title`, `line`, optional `busy`, `badge`, and `actions` (id, title, optional confirmation or details with title, line and button). Absence means no offer. The existing start and dismissal requests apply; the why action reads the skipped receipt.

A password-save offer can include `neverTitle`. Answer with `Kuvo.passwordDismiss`, the same `targetId,promptId` as a save, and `never:true`. The resident consumes the offer and remembers its original site in browser settings, without saving the password. Other sites are unaffected.

## API keys, files and notes in commands (#5655)

`vault.run` means agents on that computer use API keys, files and notes (and
sign-ins whose "Only for Signing In" the person turned off) in commands, on
every system and with every coding agent: Mac, Linux, Windows and WSL; bots,
conversations and chats.

**The tool.** `vault_run` takes `command`, `why`, an optional `timeout`, and
`variables` and/or `files`, each `{VARIABLE: "item name"}` (or `"Item.field"`
for a key with several fields). The command runs in the user's shell (`$SHELL`
as a login shell; Git Bash on Windows) in the conversation's folder. A variable
in `variables` gets an API key's, note's or password's text (at most 120,000
bytes, 30,000 on Windows: a longer one goes in `files`); a file item's variable
gets the path of a private copy (0600 in a 0700 folder under the box's
`run/vault-run`) with the file's own name where every system takes it, so tools
that look at its ending work. A variable in `files` gets such a path for a
key's or note's text, as `<variable>.txt`. The copies go when the command ends,
fails, times out or is stopped, and the folder is emptied when the box starts,
after a restart in the middle. Two items, or one item under two variables, work;
an SSH key, a sign-in kept for signing in only (one whose switch isn't stored as
off counts as on: earlier versions stored "off" as unset, so such a sign-in shows
on again until the person turns it off; until now it changed nothing in a real
home) and an integration's own token are
refused, each with its reason. An item kept only on another computer is refused
with that computer's name ("kept only on Desk, so a command on this computer
can't use it"), one that hasn't arrived yet with "try again in a moment"; neither
tells the person to do anything over there.

**Who may use it.** Each item as sign-ins are (`authorize`, split into `weigh`
and `settle`): its grants (My Bots, a bot, a project, everyone; on its own or
asking first), an Allow Once (one use within 30 minutes), Pause for an item, a
bot or everything, and an activity entry for each use, refusal and answer. An
agent without access asks with `vault_ask`; its card offers every item an agent
may be given, and the answer names the item's kind and how to use it.

**The conversation's mode and rules.** The command is weighed by the check the
agent's own shell commands go through (`kuvo_agents::permissions::command_standing`,
which runs `check` on the command text): Settings › Permissions' Blocks and the
project's, the agent's and the conversation's own rules. A Block or deny rule
refuses it in every mode ("Settings › Permissions don't let this command run.",
noted as refused, `blocked`); an Allow rule for every part of it skips the mode's
ask; a rule of the conversation's that asks, asks (in Full Access, Settings' own
Asks First rules are kept as allows, as for the agent's commands). A subagent's
command goes by the mode and rules of the conversation it works for (its role's
own rules aren't read). Otherwise the conversation's mode as applied
(`metadata.kuvo.applied`) decides: Full Access runs it as the items' own rules
say; Ask First, Accept Edits, Auto, or a mode that can't be read ask the person
every time. Before a card, a command with a character that would hide part of it
(a carriage return, a terminal code, a direction mark) or a line over 400
characters is refused, so the card shows all of it. There is one card per
command, never two: the vault's use card,
titled with the agent and every item, with `why` as its message and the whole
command as its `command` (the app wraps its long lines, each wrapped row hanging
a little, and folds it by the rows it draws, with a button that shows it whole).
One yes covers running the command and using those items for it; Always Allow is
offered only where an item itself asks, and is about those items, never about
asking for commands. The app sends Always Allow (on this card and the vault's
other cards) only after the same check that showing a value asks (Touch ID,
Windows Hello), or at once where the computer has none; the box takes it only
from the app on this computer or one paired with it, never from an agent. An app older than this card shows its title and why,
not the command. No refuses all of it. The mode and Blocks as they are
when it runs count: a Block that comes while the card is open still refuses.
Plan mode no longer exists in the box (a conversation stored as Plan runs as
Build), so nothing refuses for it.

**While it runs.** A command is stopped once something it uses is paused (the
item, its bot or conversation, or everything), or once its conversation, running
when it started, stops; the answer says why ("It was stopped: …"). Pause is
checked again as the use is recorded, so a Pause between the yes and the start
hands nothing over. Output still open after the command ends (a program it left
running) is read for two more seconds, then the answer goes.

**What agents are told.** `vault_items` lists each item an agent may use with
its kind, file name and size, and whether the user is asked first; items kept on
another computer are named with where they are. The tool descriptions say a key,
file, note or password an agent may use in a command, it can read. Hiding values
in `vault_run`'s output (as `[vault: <item>]`) keeps them out of the conversation
by accident; it is not a wall.

**Adding one for named bots.** `POST kuvo/vault/items` accepts `who`: a list of
`{bot}`, `{project}`, `{bots:true}` or `{everyone:true}`, each of which may use
the new item on its own, or asks first with `"how":"ask"` beside it (named twice,
it asks if either does); `[]` is only the person. Without `who` the item gets the
default above, given by the main computer (a main older than `vault.run` gives an
API key, file or note none). This is the one way an item gets its permissions as
it's added (a backup's restore uses it too). On one computer the grants are
written with the item, in the same transaction; in a setup they travel with the
add to the main (`Proposal.chosen`, each `{…who, how?}`, also for an only-here
item) and are written with it there, a project's naming the computer that added
it (its folder read as that computer writes it, `/…` or `C:\…`); a choice that
isn't well formed gives nothing. A pending add kept across a restart is dropped,
not sent, if the main has meanwhile become one older than `vault.run`. So an item nobody may use is
never open to anyone, even for a moment, on any computer. A main older than
`vault.run` would give its default instead, so an Add with `who` is refused
plainly until it updates ("…add it now without choosing, then choose who may use
it"); nothing is ever narrowed afterwards. An integration's own token gets no
grant either way. A file over 700 KB, or an empty one, is refused with the box's
words. Items carry `fileSize` (bytes) beside `fileName`.

**Older computers.** beta.60 and beta.61 refuse `vault_run` with their own words
and list sign-ins and SSH keys only; their copies of items, grants and pauses
work as before. A page offering a key, file or note to a bot should offer it only
for bots on computers that advertise `vault.run`.

### Security pass

- **Who can call it.** A call is taken when the box finds the running
  `vault_run` call with the same arguments in that conversation, or when it comes
  on a native agent's own per-conversation connection (only the in-process tool
  server sets that) while that conversation is running: the same rule as
  `vault_items`, `vault_ask` and `browser_sign_in` (some agents show the call
  only after it returns). The shared OpenCode connection always needs the
  matching call. The proof isn't used up: while the call runs, the same
  arguments sent again with another operation run again, and a recorded answer
  is returned to whoever repeats its session, operation and arguments. Both are
  inside the trust boundary above (a process running as the user, or the
  person's own paired app); neither gets more than the masked answer, and each
  run is weighed and recorded as its own use.
- **What's logged.** The activity journal keeps the item, the conversation, bot
  and computer, the program's name (the command's first word past any
  `NAME=value`, left out where it holds a quote, `$` or backtick), `why`, and how
  it was allowed; never a value, the command's text or its output. The box's log
  and the replay ledger (`run/owned-data/mutations`) hold only the masked answer.
- **Hiding in output.** The whole output (stdout and stderr, at most 4 MB kept)
  is masked once it ends, every form of every value found in one pass (the
  leftmost match, the longest where several start there), so a value split across
  chunks is still found. A form longer than the output isn't looked for; a value
  over 64 KB (a big file's text) is hidden as written and as base64 only, and a
  file that isn't text as its bytes read. Each value is hidden as
  written, in standard, unpadded and URL-safe base64 (also of the value with a
  line break, and wrapped at 64 and 76 columns as `base64` and `openssl base64`
  print it), hex, URL and JSON escapes, and line by line for values of several
  lines; a file also as its own bytes' base64 (whole and wrapped) and hex. A
  program that prints a value transformed any other way shows it: an agent that
  may use it could read it anyway.
- **A bot on another computer.** Values never leave a computer for a command:
  a command runs where its bot runs, with that computer's own sealed copy. An
  item kept only on another computer can't be used, and is said so.
- **Relay callers.** As in Vault 2, `GET kuvo/vault/items/:id/values` answers
  only the app on its own computer; `vault_run` answers with masked output
  only, and an app reaching this box over the relay gets no value from it.
- **Limits left.** Nothing caps how many commands run at once (each keeps up to
  4 MB of output), and a program a command left running keeps its output's two
  reader threads until it ends; `integration_credential` knows an integration's token by its
  name, as before.

## Import from a password manager's export

`vault.import` adds three local-only routes for picking website sign-ins out of an unencrypted export file on the computer where the file lives. Like `GET kuvo/vault/items/:id/values`, all three answer only the authenticated app on the same computer (`on_this_computer`) and refuse relay or SSH callers with 403 (`code: "local_only"`). No password ever leaves the box in an answer, log, activity entry, disk file, or telemetry.

- `POST kuvo/vault/import/read` with `{path}` reads the file on this computer (50 MiB file limit, 100 MiB uncompressed ZIP limit, path-traversal and zip-bomb checks, up to 50,000 logins). Format detection is by content, not only extension: Bitwarden/Vaultwarden (`.json`, `.csv`), 1Password (`.1pux`, `.csv`), and Proton Pass (`.zip`, `.json`, `.csv`). Archived and trashed items are left out. Returns `{token, source, sourceName, format, items:[{id, name, site?, sites, username?, alreadyInVault, duplicateInFile}], skipped:{cards, identities, notes, other, archivedOrTrashed, total}, leftOutFields:{totp, notes, customFields}}`. Encrypted exports return 400 with `code: "encrypted_export"` and `source` (`"bitwarden"` or `"proton-pass"`) so the app can show format-specific export help.
- `POST kuvo/vault/import/add` with `{token, ids, who?, askFirst?, onlyHere?}` adds the chosen sign-ins through the vault's normal setup-wide add path, defaulting `who` to `[{bots:true}]` and `askFirst` to `false` (`how: "own"`). Multiple usable web URLs on a login are kept in `sites`; non-web URIs such as `androidapp://` are skipped. Returns `{added:[{sourceId, id, name, site, username?}], failed:[{sourceId, name, reason}]}`; one bad item never stops the rest. A successful add immediately wipes and drops the staged preview.
- `POST kuvo/vault/import/forget` with `{token}` immediately wipes and drops the staged preview (`200 {}`). Staged logins live only in zeroized memory (`Zeroizing<String>`) and expire automatically after 10 minutes or when the box stops.

## Encrypted single-file Vault backup and restore

`vault.backup` adds five local-only routes for saving a computer's Vault to one password-protected `.kuvobackup` file and restoring it without overwriting existing items. Like `vault.import`, all five answer only the authenticated app on this computer (`on_this_computer`) and refuse relay or SSH callers with 403 (`code: "local_only"`). No password, derived key, or vault value ever leaves the box in an answer, log, temporary file, or `backup-last.json`.

- `POST kuvo/vault/backup` with `{path, password}` (at least 8 Unicode characters after NFC normalization; spaces at the ends are preserved) snapshots all locally available Vault items (sign-ins, API keys, SSH keys, files, notes, including `onlyHere` items, with their grants; excluding integration tokens), verifies Vault generations didn't change mid-read, writes ciphertext to a private `0600` temporary file beside `path`, reads it back and verifies decryption and item count, then atomically renames it into `path`. Returns `{path, items, size, createdAt, excluded:[{id, name, computer?}]}` where `excluded` lists items whose value lives only on another computer. A failed or cancelled backup leaves nothing behind and never disturbs an existing file.
- `GET kuvo/vault/backup/last` returns `{last: {at, path, items, size} | null}` from `box/vault/backup-last.json` (never the password or anything derived from it).
- `POST kuvo/vault/backup/open` with `{path, password}` authenticates and decrypts the file (256 MiB file limit, 512 MiB uncompressed JSON payload limit, up to 100,000 items), stages items in zeroized memory for 10 minutes (up to 4 staged previews, 2 concurrent Argon2id derivations), and returns `{token, createdAt, computer?, total, toAdd, alreadyInVault, willRename, onlyHereCount, byKind:{signIns, apiKeys, sshKeys, files, notes}}` with no values. Wrong password returns 400 `code: "wrong_password"`; corrupted or truncated files return 400 `code: "damaged_file"`; newer format versions return 400 `code: "unsupported_version"`.
- `POST kuvo/vault/backup/restore` with `{token}` adds items through the Vault's normal path (creating a fresh Vault if none is made yet), installing each item's exact filtered grants with it, by the add's `who` path above (never temporarily granting default `My bots`). Where the main computer is older than `vault.run`, the restore adds nothing and answers once, 409 with `code: "main_needs_update"` ("Desk can take a restore once its Kuvo Code updates, which it does by itself. Restore again then."), keeping the opened backup. Items already present (same item id, sign-in with same canonical site and username, or same kind, name and values) stay untouched; items with the same name but different content are added under the next free name (`"Name (2)"`). `My bots` and `Every agent` grants, `Asks First`, and `Only on This Computer` are preserved; single bot and project grants are restored only where they exist on this setup (falling back to nobody if none exist). One bad item never stops the others. Returns `{added, alreadyInVault, failed}` and wipes staged secrets on completion.
- `POST kuvo/vault/backup/forget` with `{token}` immediately wipes and drops the staged preview (`200 {}`).

### `.kuvobackup` v1 file format

```text
[0..12]               Magic: "KUVOVAULTBK\0" (12 bytes)
[12..14]              Format version: u16 big-endian (1)
[14..16]              Header length N: u16 big-endian (2..=4096)
[16..16+N]            Header JSON (UTF-8):
                        {"kdf":"argon2id","mKiB":65536,"t":3,"p":1,
                         "salt":"<16B base64url>","cipher":"aes-256-gcm",
                         "nonce":"<12B base64url>","compression":"gzip"}
[16+N..total-48]      Ciphertext: AES-256-GCM(key, nonce, AAD = bytes[0..16+N],
                        gzip(UTF-8 JSON BackupPayload v1))
[total-48..total-32]  AES-256-GCM authentication tag (16 bytes)
[total-32..total]     SHA-256 integrity digest over bytes[0..total-32] (32 bytes)
```

Key derivation uses Argon2id v0x13 over the NFC-normalized password (default `mKiB = 65536`, `t = 3`, `p = 1`, random 16-byte salt). On read, KDF settings and salt length in the header are bounded before Argon2id runs (`mKiB` in `8192..=262144`, `t` in `1..=10`, `p` in `1..=4`, `mKiB >= 8 * p`, salt `16..=32` bytes) so crafted files cannot exhaust memory or CPU on small servers. The trailing SHA-256 covers only public bytes to tell file damage apart from a wrong password without revealing secret information; full header + ciphertext authenticity still rests on AES-256-GCM.
