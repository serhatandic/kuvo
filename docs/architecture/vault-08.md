# Vault in 0.8

How the vault keeps its key, shares values between computers, hands them to agents and the browser,
and what its routes must never do. Fields and shapes are in the box code (`kuvo_services/src/vault/`,
`kuvo_protocol/`); this page keeps the rules and reasons. What the vault does and doesn't protect
against is in [security.md](security.md).

## Computer-held key

Rust computers advertise `vault.system-key`. The app doesn't call `POST kuvo/vault/key` for them (the
legacy route refuses to export a system-held key); it adds the first item with `POST kuvo/vault/items`,
whose answer holds `item`, not `key`. An agent's tool connection is never used for client actions.

- A made vault opens by itself after a restart. A legacy locked vault takes its old key once at
  `POST kuvo/vault/unlock`; if that key is gone, say the items are intact but unreadable for now. A
  safe-store failure refuses a mutation rather than keeping an unprotected key. No new unlock key is
  ever handed to a client.
- The wrapped file format is unchanged, a Mac's Keychain-backed vault stays readable through Kuvo
  Helper, and the old key route and the item-answer `key` field stay in the schema for earlier versions.

Where the key lives:

- A Mac with Kuvo Helper: the Helper's Keychain (a stable, signed program).
- Windows: the account's DPAPI.
- Linux, and a Mac without Kuvo Helper: `box/vault/unlock.key`, 0600 in the 0700 vault folder, owned by
  the box's account. The box refuses it, and says why, if its owner or permissions change, it's a link,
  or it has a second name (a hard link); the vault stays locked and unchanged until that is fixed.
  Kuvo never links it (the file is moved into place). Why a file: such a box starts at boot, outside
  any login session, so there is no Secret Service, and `kuvo-box` is ad-hoc signed and changes with
  each update, so a Keychain item would ask again after every update; a session keyring would lock the
  vault after every reboot.
- A vault whose key an earlier version put in the Keychain or Secret Service keeps opening from there.
  Nothing is moved; if that store can't be reached the vault stays locked and `state.lockedWhy` says why.

A legacy key supplied once is kept the same way, only after it authenticates the unchanged wrapped key.
`state.keyKept` (`keychain`, `safe-store`, `file`) is shown in Settings › Vault in words. The file is
no weaker than the trust boundary, isn't in Kuvo's backups, but a whole-disk or home-folder backup
holds it beside the vault. An earlier version doesn't read the file: going back leaves such a vault
locked, items kept. A key file that doesn't open `key.json` never hides the safe store's key. An
uninstall that keeps the home must keep the vault readable; removing the system-store entry follows
only the explicit home-removal path. A healthy empty vault may be created during backup import, after
the recovery key authenticates the archive.

**Trust boundary: the computer's user account.** A website sign-in kept for signing in only and an SSH
private key never reach an agent, its model, its environment or its files: Kuvo fills the one and signs
with the other. An API key, file, note, or a sign-in not kept for signing in only reaches the one
command an allowed agent runs with `vault_run`, and that agent can read it. Same-user processes aren't
isolated from each other.

## Bringing 0.7's saved sign-ins over

Only the authenticated local app on the Mac where they were saved gets this offer
(`GET kuvo/box/rehome`: `state:"done"`, `way:"move"`, `owed` has `"passwords"`; `signInsCard` carries
the offer, absence means none). Say first that macOS may ask to let Kuvo read the old Keychain entries.
Start with `POST kuvo/box/rehome {signIns:true}`; `signInsDismissed` hides the offer. The registered
helper is preferred for reading only if it has the original app's signing identifier. The resident compares each login directly with its local Vault before removing an original.
A mismatch leaves the original in the Keychain and the move continues with the next login.
App comparisons have a separate limit of ten mismatches in a rolling minute.

## Setup-wide list and computer-local copies

`vault.copies`: `GET kuvo/vault` returns the main computer's accepted list through whichever computer
the client reaches. New item fields are optional for older computers.

- `onlyHere:true` keeps a value on the computer taking the request; `false` (the Add default) on all.
  The list carries local-only metadata, never another computer's values. To edit or show a local-only
  item, reach its holder; never transfer the secret to the client. Removing an item retires local
  copies as computers reconnect; a computer added later asks for the accepted copies.
- A computer can use its last received copy offline. Setup-wide edits need the current main and
  supported members; show the route's explanation rather than saving a divergent list. After an
  accepted change whose copy is still being kept, refresh rather than repeat Add. Older items with the
  same name are both kept; the non-main one takes the computer's name as a suffix.
- During first sync the writer finishes importing its own older items before preparing an edit.
  The main checks for a prior list and finishes importing its originals before deciding a new
  proposal. A refusal while waiting for either step is final for that proposal. An unanswered
  proposal can still be recovered using its original revision.
- A shared project grant carries a `computer` key, so equal-looking folder paths on different computers
  aren't the same grant. Integration credentials stay computer-local; the one exception rides the same
  encrypted peer mail, a Marketplace token pasted for another computer
  ([marketplace-sign-in.md](marketplace-sign-in.md)). The Vault page lists them read-only
  (`GET kuvo/marketplace/tokens`); Integrations is where they're managed. A row opens its own sheet
  over the page. A pasted token is shown there as any value is (below): by the app on the computer
  that keeps it, after the same check, noted in the activity. The list names the vault `item` only
  for the computer answering; another computer's token and an OAuth sign-in have nothing to read,
  and the sheet says why.

### What a value travels in between computers

A value goes between computers only as a vault copy, sealed twice:

- **On the way.** The holder sends peer mail to one other computer (`box/crates/kuvo_services/src/vault/copies.rs`:
  a `copy` message in 24 KB parts, answering a `want` that only a setup member the signed catalogue
  shares the item with can make). Each part is sealed with `Noise_K_25519_AESGCM_SHA256`, prologue
  `kuvo-link mail v1` (`kuvo_wire/src/mail.rs`), from the sender's computer key to the receiver's: only
  that computer opens it and it knows the sender. The relay can't read it. A change made elsewhere to
  an item one computer alone keeps (`change_on_holder`) and an integration token (`send_token`) ride the
  same lane.
- **At rest.** The receiver seals the value in its own vault with its own vault key (AES-256-GCM). The
  signed catalogue carries names, sites and permissions, never values.

The app reaches another computer's box over a Noise IK session, encrypted on the way but clear at the
far end, so a value is never sent through it: `GET kuvo/vault/items/:id/values` answers only the app on
its own computer (`Caller::Local`) and refuses a caller over the relay or SSH with 403 and a plain
reason; no other route returns a value to another computer. A box serving its Vault page to another
computer's app marks a shared item's `shows` with `local:true`: the app reads it from the box on its own
computer. The app does so whether or not the other box says `local`, so older boxes (beta.60, beta.61)
aren't asked either; an older app reading a newer box gets the refusal. A value Show read is never sent
back with Save (it goes as unchanged).

### This computer's own records

The items this computer has and who may use them are rows in `box/vault/vault.db`, signed with the Vault's
key ([stored formats](stored-formats.md#the-vaults-records)); the values stay in the Keychain or in
`box/vault/values/`. A change writes its rows and its value, never the lists.

### The setup's list

The list of a setup's items, with who may use each, isn't in the setup document: every computer has it in
a database of its own ([stored formats](stored-formats.md#the-vaults-list)), and the document signs what it
comes to (`vaultList`: a number, a count, a digest, the main that signed it and the last small changes).
So the document doesn't grow with the Vault, and a change is one row.

- **Only the main changes it.** It writes the change beside its list, signs it, and then takes it. Killed in
  between, the next start goes by the document.
- **Whoever lacks rows** asks the main, or else another computer, for the groups that differ, and takes them
  only where the whole comes to what's signed. Until then the last whole list counts.
- **Where nobody has them** and the main can't be reached, an item in a group that changed asks first. A new
  main goes on from its last whole list once everyone else has said they lack the rows, or after ten minutes.
  It signs that with a higher number and says what it goes back from; items that may have changed ask first
  from then on, and a notice says so.
- **Its number only goes up.** A main that took over with an older list signs it again, above the later one,
  as soon as it knows of that: its own, or another computer's (`listOlder`). One that was put back to an
  earlier day in its own turn hears it with the setup's other values (`Owner::take_back`, "A main put back
  to an earlier day" in [PROTOCOL.md](../../protocol/PROTOCOL.md)), changes nothing until it has signed
  what it has as a branch above both (also while the Vault is locked), sends none of the setup's values
  before that, and the others then give it again
  what was said since. Of two changes to one login in the same turn, the one made later counts, by the time
  each has: the main counted on from the earlier day, so there the higher number may be the older.
- **A list that can't be read any more** is put aside (`.damaged`) and comes back from the others, on the main
  too. A computer that leaves a setup removes its list.
- **A pause counts at once.** A computer that lacks rows still takes a pause of a bot or of everything from
  the signed document.
- **A computer that comes back** gives the main what it alone had: items as they were, with their pause, and
  removals, pauses and narrower permissions. A wider permission is given again by the person. All
  of it keeps the number it was made with, so of two changes of one item, or a change and a removal, the
  later one stays whoever comes back first. Where something was signed after that computer's list that
  nobody has, its items ask first.
- **Only an answer for good lets go of a change that waited** (400, 404, 410 or 422). The main refuses with 409
  also while it has no lease, or another computer needs an update: that change is sent again, less and less
  often, and at once when a computer comes, goes or updates. A new item whose name was taken meanwhile
  comes in with its computer's name behind it. The person who's waiting for an answer gets any refusal.
- **A computer without `vault.list`** in a setup that has one can't see that its change was taken, and lets go
  of the password on any refusal. The main takes its new item first and refuses it then, saying it's in the
  Vault. Items from its own Vault aren't answered: it keeps them, and brings them over once it's updated.
- **A change that waits outlives an older list.** Where a new main has the item as it was before the change it
  builds on, it goes on from the one that main has; where it lacks the item, everything asked of that waits until it's back, also a removal: that the
  main doesn't have it doesn't say it was removed. Something stricter (a pause, a permission taken away)
  counts whatever the list said when it was asked for.
- **Many at once wait in a batch**, sealed, until the main has them. A batch goes once each of its own items is
  in the list, was removed, or is kept here unused. It outlives the setup it was for: where the computer
  leaves that one, its items are its own again and go to the next.
- **An item that isn't in the list** and wasn't removed keeps its password, unused. Where the computer was
  away too long to know, or another item has its name by then, the item shows as paused: Remove lets go of
  it, Resume adds it again.

### Showing a value in the app

Before the app reads a kept value it asks the system's check (Touch ID, Apple Watch or the Mac's
password, or Windows Hello where set up; `shows.reason` says what it's for). One approval lasts five
minutes and ends when the screen locks or the app quits. Cancelled or failed: nothing is read or shown.
Where the computer has no check, the value is read as it would be without one. Adding or changing an
item without showing its old value, a bot's use of an item, and a sign-in filled in the browser ask
nothing. The check is the app's (`gpui/kuvo/src/confirm_you.rs`).

A value stays shown only while the page still offers it from the same place. Each time the page is read
again, one whose row is gone (signed out or deleted from another computer) or is kept as another item
goes from the open sheet, a read still under way is dropped, and a sheet that only showed it closes
(`FormSheet::page_read`).

## Vault settings page

`GET kuvo/settings/vault` is a settings-page description; the client draws it and never infers
permission or copy state itself. The box names the reason an action is unavailable when the item lives
elsewhere.

- Who may use an item is picked from every bot of the setup, on any computer: this one's and what the
  others last told it of theirs (`elsewhere` in `kuvo/bots`; nothing more is asked or sent). A bot's row
  says its computer where that isn't this one, or another bot has its name; in a list, every row does
  once they're on several computers. A permission is the bot's id:
  it holds while its computer is away and after a move, and one of a bot no computer lists can only be
  taken away. An item kept only here isn't offered to another computer's bots. A computer that hasn't
  said its bots yet is named under the list. What a bot gets is still decided where it asks.
- The page says each bot once (`bots`), however many items it lists. An item's form has a field for each
  that may use it, and `rest`, what it offers the others; an add sheet's picks are `many.all`. The app
  puts them together when a sheet opens. `vault-any-bot.test.mjs` holds the bytes: twice the items is
  never twice the bots.
- Every permission is listed, also a deleted bot's on a computer alone: what can't be seen can't be taken
  away. Who Can Use It and an import check for themselves that a bot is there and can reach the item.
- One A–Z list of every kind. A bot's `vault_ask` may name the `kind` and `name` it wants; its Give… is
  that kind's add sheet with the name filled in and only that bot chosen. Give… on a conversation's ask,
  or for a bot the page doesn't list, gives it once to the one that asked and chooses nobody more.
- `vault_ask_to_save` asks the person to save something, and gives nobody the use of it. It has the
  same card and late delivery as `vault_ask`, but its request can only be saved or declined: every way
  to give an item (`once`, `always`, `allowKey`) is refused for it. The item is added with no grants,
  and the agent hears the name it was saved under, never the value. A save whose name is, or
  contains, the value is refused, as the agent is told the name. Where the name is taken, the person
  chooses: Keep Both saves under a numbered name, Replace takes the place of that exact version, of the
  same kind, and clears its grants in the same transaction. A version changed meanwhile, an item kept
  on one computer or an integration's token is never replaced. A save cut short (a restart, a receipt that
  never came) isn't opened again: the agent hears that it couldn't be confirmed. The Vault page
  doesn't list these requests, since an older app would offer Give… there; an older app's card
  says so and has only Don’t Save. It's a tool of its own because an older box would ignore a flag on
  `vault_ask` and ask for access.
- A conversation's card for a `vault_ask` that names a `kind` offers only items of that kind (an API
  key is a key without an SSH private key). An authenticated client with an unlocked Vault also
  gets an inline form for a new item of that kind. The requested name is a suggestion, numbered
  if it matches a known name or ID, including items listed before their copy arrives. The
  suggested name and site go through the same value checks as the reason before the request is
  recorded. The card suggests an eligible exact name first, then a unique exact site
  match of the requested kind. The suggestion grants nothing. Other items and the inline form
  stay available through the picker and the option to add a new item. Giving an existing item
  requires its ID. The owner verifies the live caller and reserves the request before the save.
  It excludes IDs already present locally or in its accepted catalogue from the save receipt.
  Decline, withdrawal and Save compete for that same decision. A definite refusal releases
  the reservation. Across a restart or lost acknowledgement the journal holds only a notice
  of interrupted consent, never a reusable permission. The masked field keeps no undo history
  or draft. Its value goes only to the local Vault add route with `who: []` and the same
  setup-wide copy default as Vault Add. A member never queues this proposal for replay.
  The main stages it for recovery only if its exact revision is published. The owner's Vault
  waits for that copy before answering. One use binds the conversation to the item id, changed
  stamp and revision. Commands check the same version under the value reader's writer lock.
  When no item matches, older clients still get the `note` pointing to Give… under Waiting for You. Both answer routes refuse an item of another kind. Only a person's answer answers an ask: a call
  that stops first is told it stopped, never that nothing was given. A conversation's request
  for an item is posted at once. One to use an item waits a minute, in case the person is right there;
  then the call returns without the item, and the same call finds its own request again. Both stay
  until answered, withdrawn or their conversation or bot is deleted, also after a restart. The owner
  delivers a later answer to the conversation as a message; a yes is kept only in memory, for the
  identical call, once.
- The Backup row and the import and restore steps are offered only to the app on the same computer. A
  page from an older box keeps its older shape (Website Sign-ins, SSH Keys, Other Saved Items), which
  the app still draws.
- The page's foot says where the key is kept in each system's words, and that bots never see SSH private
  keys or sign-in-only passwords but can read keys, files and notes they may use. It doesn't say that any
  program running as you reaches what you can; the Vault keeps values from bots and other people, not
  from your own account.
- The SSH `private_key` field alone has `checkSecret:true`: send its text to the settings form check on
  the same authenticated computer. Never send other secret fields unmasked in a check. SSH rows have a
  `copy-public-key` action that works even when the holder is away.

## Agent browser sign-ins and their ask cards

`vault.browser-fill`: an agent names an item (or lets the browser pick an allowed one) in
`browser_sign_in`; the resident verifies the live call and the current site, retrieves the value
internally and fills the fields. Raw `POST kuvo/vault/fill` is for the authenticated local browser
only, not an agent API. A request from another site is refused and recorded. A user decision made while
the page changes never fills the password into the new page.

The saved site includes a non-default port. A host saved without a port matches the default
port only for automatic use. Older logins kept just the host. For another port on that same
host, the browser offers the login for an explicit choice. An agent needs approval for that
one sign-in, even with a standing grant. The card names the port. The browser checks the
original origin again when approval returns and in the document immediately before filling it.

A conversation’s asks include live browser sign-ins as `kind: "browser"` on the local and peer
routes. The fields use the question card with a `masked` flag. Keep every field out of drafts,
including the username. Submit `answers` by field key or `dismiss: true` to the session’s ask
route on its computer. Only that live browser request can consume the answer. Older clients
skip the separate kind so they never draw a password as an ordinary question.

`vault.browser-asks`: sign-in cards in `GET kuvo/asks` carry `savedItems` (no values; the old `saved`
field stays for earlier computers). `POST kuvo/asks/:id {answer:"signIn", savedId, savedChanged}`; a
changed or deleted choice is refused, so refresh. `save:true` makes a website sign-in through the vault
and is never sent without the user's consent. Never-save sites and the offer-to-save setting apply to
the actual origin. The response holds no values; the answer goes only to the waiting browser, never to a
different or closed one. If the page closed during an explicit save, the sign-in stays saved and the
response says the browser is no longer waiting.

## SSH keys

`vault.ssh-keys`: add or change private keys on every computer, pasted (line breaks kept) or generated
(`generate:"ed25519"`), never both in one patch. Ed25519, RSA and ECDSA; encrypted and unsupported keys
get a plain refusal. The private key follows the same encrypted-copy and `onlyHere` rules as other
items. `vault.ssh-key-check` (`POST kuvo/vault/ssh-key/check`) uses Add's parser, saves nothing, makes no
vault and needs no unlocked vault; its type, bits and fingerprint fields come from the public key even
on a computer without the private copy.

`vault.ssh-agent` / `state.sshAgent` indicates that a computer can sign SSH requests for its agents.
Each holder gets a stable private endpoint in `SSH_AUTH_SOCK`, removed when the holder ends. On Mac,
Linux and WSL this is a Unix socket. If the path is too long, `sshAgent` is false with the reason.
On native Windows the holder and resident derive a local named pipe from the installation's IPC key,
the user's SID and the registration name. The protected ACL grants only that SID access. Every pipe
instance rejects remote clients. Git uses Windows' own SSH client unless configured otherwise.
Both transports use the same checks and signing code. No private key file or plaintext reaches an agent.

Attribution: Claude and Grok Build have a dedicated holder per conversation (exact). Codex threads get
separate socket paths in the native shell configuration. OpenCode's shared server has no per-session
shell environment, and Antigravity's shared holders can't prove conversation identity even with
one active turn. A single active root may be recorded as a hint, never as a scoped authorization. An
ambiguous holder may sign only where a grant doesn't need conversation identity. Activity records the
holder and any known conversation. An SSH client gets SSH's standard refusal; activity and `vault_items`
give the plain reason for scoped keys.

## Permissions, Pause and activity

- `vault.grants-default`: a new website sign-in or SSH key gets `{who:{bots:true}, how:"own"}`; with
  `vault.run`, an API key, file or note added from then on too, unless Add says `who`. Older imported
  items keep their permissions; backup restores still need approval.
- `POST kuvo/vault/grants {item, who, how}`: `who` is `{bots:true}`, `{bot}`, `{project:<absolute
  folder>}` or the older `{everyone:true}`; `how` is `"own"`, `"ask"`, or null to remove. The first rule
  when narrowing to some bots/projects sends `replaceScope:true` with a specific grant: broad grants
  are retired atomically. A matching bot/project Ask beats a broader Own and another matching scoped
  Own. An Allow Once stays valid for its use. A key with the default grant works from an ambiguous
  shared holder; a scoped-only key, or one needing an attributed Ask, fails closed if the conversation
  can't be identified.
- `vault.pause-setup`: `POST kuvo/vault/pause {paused, item?, bot?}`; no selector pauses all agents,
  otherwise exactly one. Pause follows the setup-wide catalogue; a local-only item is paused where it
  lives. An offline computer can still use the item until it reconnects and gets the Pause. A local
  automatic safety pause clears only by an explicit resume for that same target.
- `vault.activity-merged`: the box reads each computer's own journal, merges newest first and applies
  the limit; journals aren't replicated. A silent computer's quiet note is shown beside the entries.
  `before` is an exclusive timestamp (equal timestamps at a page edge may need a wider page). The app
  never picks a computer for history nor merges anything.

## Browser panel: your own password prompts

`vault.browser-password-prompts`: events and commands on the `kuvo/browser/view` WebSocket
(`Kuvo.passwordOffer`, `passwordSaveOffer`, `passwordPromptClosed`; `passwordUse`, `passwordSave`,
`passwordDismiss`, in `gpui/kuvo/src/browser_view/prompts.rs`). Rules:

- Delivered only to the authenticated app's open view on its own socket; never shown as agent ask cards
  or sent to an agent. The prompt `id` is opaque and one-time, not a vault item id.
- No password is ever in an event or sent in a prompt action. `passwordUse` fills the still-current form
  and never submits; it sends the offered item's exact id and change stamp, needs no bot/project grant
  (your own choice) but an item-specific Pause still applies. `passwordSave` is itself the consent and
  uses the same durable setup-wide add as Settings. `passwordDismiss` with `never:true` on a live save
  offer sets the never-save setting for that site only.
- Prompts expire after two minutes and belong to the current view connection; closing the view,
  switching tabs, explicit navigation or a restart clears them. A save offer can survive the navigation
  a submitted sign-in causes on that tab. A use offer is bound to the exact document, original origin
  and form fields; if any changed, or the answer is stale or replayed, it is refused. A refused save
  also consumes the offer. If the connection closes during an approved save, the item may already be
  saved: check before retrying.
- Scope: a single visible current-password field in a top-level native same-origin POST form on HTTPS
  (or the local test site). Save is offered only for text typed or pasted into an initially empty
  password by this viewer after a trusted native submit, never for a password a bot, browser, site or
  another viewer filled. Custom, iframe or ambiguous forms, cross-origin submits and unverifiable edits
  get no offer. The candidate stays only in short-lived memory, never in a prompt or log.

## API keys, files and notes in commands (`vault.run`)

Agents on a computer that advertises `vault.run` use API keys, files and notes (and sign-ins whose
"Only for Signing In" is off) in commands, on every system and with every coding agent.

**The tool.** `vault_run` takes `command`, `why`, optional `timeout`, and `variables` and/or `files`
(`{VARIABLE: "item name"}` or `"Item.field"`). It runs in the user's shell in the conversation's folder.
A variable gets the text (at most 120,000 bytes, 30,000 on Windows; longer goes in `files`); a file
item's variable, or a `files` entry, gets the path of a private copy (0600 in a 0700 folder under
`run/vault-run`, keeping the file's own name). Copies are removed when the command ends, fails, times
out or is stopped, and the folder is emptied when the box starts. Refused with a reason: an SSH key, a
sign-in kept for signing in only (a switch not stored as off counts as on), and an integration's own
token. An item kept only on another computer is refused naming that computer; one that hasn't arrived
says "try again in a moment". Neither tells the person to do anything over there.

**Who may use it.** As sign-ins are (`authorize`: `weigh` and `settle`): grants, Allow Once (one use
within 30 minutes), Pause, and an activity entry for each use, refusal and answer. An agent without
access asks with `vault_ask`; the answer names the item's kind and how to use it.

**Mode and rules.** The command goes through the same check as the agent's own shell commands
(`kuvo_agents::permissions::command_standing`). A Block or deny rule refuses it in every mode; an Allow
rule for every part skips the mode's ask; a conversation rule that asks, asks (in Full Access, Settings'
Asks First rules are kept as allows). A subagent's command goes by the mode and rules of the
conversation it works for. Otherwise the applied mode (`metadata.kuvo.applied`) decides: Full Access
runs it as the items' own rules say; Ask First, Accept Edits, Auto, or an unreadable mode ask every
time. Before a card, a command with a character that would hide part of it (carriage return, terminal
code, direction mark) or a line over 400 characters is refused, so the card shows all of it.
- One card per command, never two: the vault's use card with the agent, every item, `why` and the whole
  command. One yes covers running it and using those items. Always Allow is offered only where an item
  itself asks, and is about those items, never about commands. The app sends Always Allow (on this card
  and the vault's others) only after the same check that showing a value asks; the box takes it only
  from the app on this computer or one paired with it, never from an agent. An app older than this card
  shows title and why, not the command. Mode and Blocks as they are when it runs count: a Block that
  arrives while the card is open still refuses.

**While it runs.** A command is stopped once something it uses is paused (item, bot, conversation, or
everything) or its conversation stops; the answer says why. Pause is checked again as the use is
recorded, so a Pause between the yes and the start hands nothing over. Output still open after the
command ends is read two more seconds.

**What agents are told.** `vault_items` lists each item an agent may use with kind, file name, size and
whether the user is asked first; items elsewhere are named with where. A key, file, note or password an
agent may use in a command, it can read: hiding values in `vault_run`'s output (`[vault: <item>]`) keeps
them out of the conversation by accident; it is not a wall.

**Adding one for named bots.** `POST kuvo/vault/items` accepts `who`: a list of `{bot}`, `{project}`,
`{bots:true}` or `{everyone:true}`, each may use the item on its own or asks first with `"how":"ask"`
(named twice, it asks if either does); `[]` is only the person. Without `who` the item gets the default
above, given by the main computer (a main older than `vault.run` gives an API key, file or note none).
This is the one way an item gets its permissions as it's added (backup restore uses it too). On one
computer the grants are written with the item in the same transaction; in a setup they travel with the
add to the main (`Proposal.chosen`, also for an only-here item) and are written with it there, a
project's naming the computer that added it. A choice not well formed gives nothing. A pending add kept
across a restart is dropped, not sent, if the main has become one older than `vault.run`. So an item
nobody may use is never open to anyone, even briefly. An Add with `who` to a main older than
`vault.run` is refused plainly until it updates; nothing is ever narrowed afterwards. An integration's
own token gets no grant. A file over 700 KB, or an empty one, is refused.

**Older computers.** beta.60 and beta.61 refuse `vault_run` and list sign-ins and SSH keys only; their
items, grants and pauses work as before. Offer a key, file or note to a bot only on computers that
advertise `vault.run`.

### Rules the command path keeps

- **Who can call it.** A call is taken when the box finds the running `vault_run` call with the same
  arguments in that conversation, or on a native agent's own per-conversation connection (only the
  in-process tool server sets that) while that conversation runs; the shared OpenCode connection always
  needs the matching call. The proof isn't used up: the same arguments sent again with another operation
  run again, and a recorded answer is returned to whoever repeats its session, operation and arguments.
  Both are inside the trust boundary; neither gets more than the masked answer, and each run is weighed
  and recorded as its own use.
- **What's logged.** The activity journal keeps the item, conversation, bot, computer, the program's name
  (the command's first word past any `NAME=value`, left out where it holds a quote, `$` or backtick),
  `why`, and how it was allowed; never a value, the command's text or its output. The box's log and the
  replay ledger (`done` in `run/messages/messages.db`, kind `vault`) hold only the masked answer.
- **Hiding in output.** The whole output (stdout and stderr, at most 4 MB kept) is masked once it ends,
  every form of every value in one pass (leftmost, longest), so a value split across chunks is still
  found. Forms: as written, standard, unpadded and URL-safe base64 (also with a line break, and wrapped
  at 64 and 76 columns), hex, URL and JSON escapes, line by line for multi-line values; a file also as
  its bytes' base64 and hex. A value over 64 KB is hidden as written and as base64 only. A program that
  prints a value transformed any other way shows it: an agent that may use it could read it anyway.
- **Hiding in requests.** What an agent writes for the person (`need` and `why` of `vault_ask`, `why` of
  `vault_run` and of a browser sign-in) is searched the same way as it's taken, before it's cut to length,
  noted in the activity, kept, or shown on a card, in the bell or in a notice (`hear`). Each value shows as
  the same dots, never its item's name, which can be another item's value. The words are then put on one
  line (each run of Unicode whitespace becomes one space) and searched again with each form put on one
  line the same way, so a value written with other spacing doesn't show there. Hidden are the values that agent
  may have from `vault_run` (granted, asking first or not, or allowed once and not used yet). If those
  values can't all be read (the vault locked, its files changed, its setup's list not here yet), the
  request still goes out with the agent's words left out, and says why.
- **A request never confirms a guess.** An agent is told of its own request by its id and kind alone
  ("for an API key"), in `vault_items` and in a late answer, with the decision and the item it was given:
  never its title or why, which show whether something was hidden. A repeated call finds its earlier
  request by a mark of what it wrote, not by what's shown: an HMAC under the vault's own key, kept with the
  request, or under a key of this start only while the vault's isn't here. The mark (`words` in
  `run/vault-asks.json`) is optional: without it, a repeated call is a new request. The plain digest of
  a command's invocation leaves its `why` out.
- **A bot on another computer.** Values never leave a computer for a command: it runs where its bot
  runs, with that computer's own sealed copy.
- **Limits left.** Nothing caps how many commands run at once; a program a command left running keeps
  its output's two reader threads until it ends; `integration_credential` knows an integration's token
  by its name.

## Import from a password manager's export

`vault.import`: three local-only routes (`import/read`, `import/add`, `import/forget`) for picking
website sign-ins out of an unencrypted export on the computer where the file is. All answer only the
authenticated app on the same computer and refuse relay or SSH callers with 403 `local_only`. No
password ever leaves the box in an answer, log, activity entry, disk file or telemetry.

- `read` stages the logins in zeroized memory under a `token` (expires after 10 minutes or when the box
  stops) and returns items without passwords. Format is detected by content: Bitwarden/Vaultwarden,
  1Password, Proton Pass. Limits: 50 MiB file, 100 MiB uncompressed ZIP, path-traversal and zip-bomb
  checks, 50,000 logins. Archived and trashed items are left out. Encrypted exports return 400
  `encrypted_export` with `source` for format-specific help.
- `add` goes through the normal setup-wide add, defaulting `who` to `[{bots:true}]`, not ask-first. One
  bad item never stops the rest. A successful add wipes the staged preview; `forget` does too.

## Encrypted single-file backup and restore

`vault.backup`: five local-only routes (same 403 rule) saving a computer's Vault to one
password-protected `.kuvobackup` file and restoring it without overwriting. No password, derived key or
value ever leaves the box in an answer, log, temporary file or `backup-last.json`.

- `backup {path, password}` (at least 8 Unicode characters after NFC; end spaces count) snapshots every
  locally available item with its grants, including `onlyHere` ones, not integration tokens; checks
  that vault generations didn't change mid-read; writes ciphertext to a private 0600 temporary file
  beside `path`, reads it back to verify decryption and count, then renames it atomically. Items whose
  value lives only on another computer are listed as `excluded`. A failed or cancelled backup leaves
  nothing behind and never disturbs an existing file.
- `open` authenticates and decrypts (256 MiB file, 512 MiB payload, 100,000 items), stages items in
  zeroized memory for 10 minutes (up to 4 previews, 2 concurrent Argon2id derivations) and returns
  counts only. 400 codes: `wrong_password`, `damaged_file`, `unsupported_version`.
- `restore {token}` adds through the normal path (making a vault if none), installing each item's exact
  filtered grants with it by the add's `who` path, never temporarily granting default My bots. If the
  main is older than `vault.run`, it adds nothing and answers 409 `main_needs_update`, keeping the
  opened backup. Items already present (same id, same sign-in site and username, or same kind, name and
  values) stay untouched; same name with different content gets the next free name ("Name (2)").
  My bots, Every agent, Asks First and Only on This Computer grants are kept; single bot and project
  grants are restored only where they exist on this setup (else nobody). One bad item never stops the
  others. `forget` wipes the staged preview.
- `GET .../backup/last` reads `box/vault/backup-last.json`.

### `.kuvobackup` v1 file format

```text
[0..12]               Magic: "KUVOVAULTBK\0"
[12..14]              Format version: u16 big-endian (1)
[14..16]              Header length N: u16 big-endian (2..=4096)
[16..16+N]            Header JSON: kdf argon2id (mKiB 65536, t 3, p 1), salt (16B),
                      cipher aes-256-gcm, nonce (12B), compression gzip
[16+N..total-48]      Ciphertext: AES-256-GCM(key, nonce, AAD = bytes[0..16+N], gzip(JSON payload v1))
[total-48..total-32]  AES-256-GCM tag (16 bytes)
[total-32..total]     SHA-256 over bytes[0..total-32]
```

Argon2id v0x13 over the NFC-normalized password. On read, the header's KDF settings are bounded before
Argon2id runs (`mKiB` 8192..=262144, `t` 1..=10, `p` 1..=4, `mKiB >= 8*p`, salt 16..=32 bytes) so
crafted files can't exhaust memory or CPU on small servers. The trailing SHA-256 covers only public
bytes, to tell damage from a wrong password; authenticity rests on AES-256-GCM.
