# Integration sign-ins across computers (Rust)

An installation is setup-wide; each computer's OAuth grant or access token is stored only in its own vault.
OAuth refresh credentials are not copied. Sign-in makes a computer's vault if it has not been made yet; this is not a locked vault.
Its key is kept as [vault-08.md](vault-08.md) says (a private file on Linux and a Mac
without Kuvo Helper), so no computer needs a keyring or a login session for it.
If the vault is locked or can't be made, the sign-in fails on that computer, with the
reason, before opening the provider's page. The following routes are available when
`kuvo/info.features` names `marketplace.sign-in-all`.

For installed web apps whose `auth` is `oauth` or `token` (the existing app
 detail route also says `computerSignIn:true`):

- `GET kuvo/marketplace/apps/:id/connections` → `{computers, offered}`.
  Each row is `{key, name, state, signedInAt?, problem?, removed?}`. States: `connected` (the
  computer has a credential; no known refusal), `not-signed-in`, `signing-in` (waiting for the browser), `refused`
  (the service refused an attempt or saved credential), `away`,
  `locked` (unlock the vault), `unavailable` (no reliable answer, including
  an older computer), or `waiting-for-integration` (the new installation is still reaching that computer). The timestamp is
  milliseconds since the Unix epoch, omitted when unknown. Older grants use
  the credential's creation time; refreshes do not change the sign-in time.
  `offered` names the keys of computers presently able to start a sign-in.
  It is a level-triggered notice: after an away computer returns, read this
  again, including after a restart, and offer any newly listed computers.
  The older local app-detail `connection` value derives from the same check:
  `ready`, `sign-in` (missing or refused), `locked`, or `unavailable`.
- `POST kuvo/marketplace/apps/:id/sign-in-all` with `{action:"start"}`.
  Returns `{attempt, state, computers, current?, cancelPending?}`. The attempt
  belongs to the computer answering this request; use that same computer for
  later progress requests. `state` is `running`, `finished`, or `cancelled`.
  Every row uses the connection shape above; a failed attempt to start on a computer can include
  a `problem` with that computer's reason. If running without a current computer, poll with `{action:"next",attempt}` until the installation reaches the remaining computers. `current:{computer, signIn?}`
  names one computer only. `signIn` is the existing OAuth connect response
  (`attempt, opens, title, callbackLabel, submit`) from that computer. For
  a token integration, `signIn` is omitted: the token is pasted once here and saved with
  `save-token` (below).
- With the new remote sign-in capability open `current.signIn.opens` on the
  initiating computer. Send status, cancel, and a pasted callback address to
  `current.callbackComputer` (the initiating computer for the new path).
  For older clients or target computers, the legacy path is still usable:
  open `current.signIn.opens` with the existing remote sign-in forwarding
  armed for **current.computer**. Keep that addressed client alive for the
 listener lifetime, and close its forwarding before opening the next page. Forward the address directly to
  **that computer's** `POST kuvo/marketplace/apps/:id/finish` with
  `{attempt:current.signIn.attempt,address}`. A local browser can finish
  directly when it is on that computer; otherwise #923's callback forwarding
  or Paste the Address Instead supplies the address. The target validates
  the address/state/attempt and exchanges the code locally. In that legacy path do not send the
  callback to the coordinator. Never store the callback or token in shared settings.
  Token apps use that computer's existing `POST .../connect {token}` instead.
- `POST .../sign-in-all {action:"next",attempt,computer:current.computer}`
  polls progress on the coordinator and advances only after the current
  computer finishes. It returns the same page while waiting. Once connected,
  it returns the next computer's page or `finished`; a computer that goes
  away is skipped and reappears in the connection notice when back. Retrying
  an old computer's next request does not advance a different computer.
- If a provider rejects the sign-in or you choose to leave it for later,
  `POST .../sign-in-all {action:"skip",attempt,computer:current.computer}`
  cancels that computer’s current attempt and continues with the others. A
  skipped or expired attempt has `skipped:true` in its progress row; its
  live connection status is unchanged.
- `POST .../sign-in-all {action:"cancel",attempt}` stops walking the list and
  invalidates the current OAuth attempt if reachable. Close the app's browser
  forwarding on cancel. `cancelPending`, if present, identifies a computer
  on which cancellation could not be confirmed; the original OAuth attempt
  expires after ten minutes. Already completed sign-ins are kept.
  A subsequent start collects fresh statuses. Flow state is in memory
  on the coordinator; after a restart or expiry, start again.

For custom web integration addition, `POST kuvo/marketplace/apps/custom` with
`{input,title?,check:true}` returns the usual check fields plus
`duplicates?:[{id,title,kind,computer?,computerName?,revision}]` and
`uncheckedComputers?:[{key,name}]`. Exact normalized endpoint comparison includes
the path, not merely the origin. Catalog addition also checks for duplicates.
No addition occurs on an unresolved duplicate (409, same list). If the
 setup authority finds that a shared entry has changed in the meantime,
 recheck the address before offering the replacement again. Choose
`duplicateAction:"use-existing", existing:<id>` to return that entry unchanged;
a legacy local entry remains on its original computer (only replacement
 installs the integration across the setup). The successful use response is
 `{id,kind,installed:true,usedExisting:true}`. Or send
`duplicateAction:"replace", duplicates:<the returned list>` with the original
add fields. Shared old entries are replaced together; local entries are
removed on their computers only when the checked settings still match. Any
removal that cannot be confirmed appears in `problems`. Unchecked computers
could have older entries, so show that their settings could not be checked.
Read `GET kuvo/marketplace/apps/:id/duplicates` on returning computers: it
returns `{duplicates,uncheckedComputers}` even for already installed apps.
To resolve a duplicate for an installed app, send the same explicit
replacement decision to `POST kuvo/marketplace/apps/:id/add`. Recheck before retrying a partial replacement.
A new web add discovers OAuth from the initialize challenge before saving. If the
provider does not offer dynamic client registration, the request is refused with
key/header guidance so the user can edit the same form; a configured Authorization
header bypasses OAuth discovery. The discovery client keeps both IPv4 and IPv6 in
Happy Eyeballs, preferring IPv4 where the OS has no IPv6 route. Only connection
failures before an HTTP request is sent are retried within the existing request
time budget. Connection failures name the computer and host; protocol or sign-in
errors are reported separately. Agent tool calls retain their ordinary connection
budget.
To start the new fleet flow instead of the old local-only OAuth flow, send
`signInAll:true` in the custom add request and call the start route after add.
Older clients that supply another computer in a custom web add but expect the
local-only OAuth reply get `signInError` naming that computer, not an OAuth page
for the wrong computer. The integration itself is added across the setup. Direct `/connect` requests
with an explicit `computer` key must be sent to that computer, otherwise they
are refused before starting OAuth or saving a token.

All-computers removal is a shared change on the main computer, not a local disconnect. A member
checks the main's signed commit receipt and the accepted installation revision
before reporting success. A main advertising `marketplace.app-snapshot` attaches
the signed Marketplace state to its reply, or answers an explicit refresh; with
older mains the member waits for ordinary replication of the committed revision.
A resident with no accepted setup cannot use a leftover standalone store.
Removed apps disappear from the list and free their names immediately. Re-adding
a removed name gives it a fresh installation identity, so even a computer that
missed the removal revision cannot use its previous sign-in.

First-time installations and credential names retain the beta.57 format.
Older members can still use first-time installations and sign in across
computers, but their sign-in status for a re-added installation cannot be
confirmed until they update. An older main can commit and replicate a removal,
but cannot retain the new removal or installation markers when rewriting the
installation list. The missed-removal protection therefore requires an updated
main; an already valid credential is not erased merely because an older main
omits the new optional field.

## Per-computer checklist (Rust)

The `marketplace.remote-sign-in` capability adds the checklist to installed, sign-in-requiring
web integrations in both `GET kuvo/marketplace` and `GET kuvo/marketplace/apps/:id`.
Each `signIns` row has `computer` (setup id), `name`, `here` (boolean), `state`,
`words`, and `actions` (id and title). `at` is the known sign-in time in milliseconds;
`line` is an optional explanation. States are signed-in, not-signed-in, signing-in,
refused, away, cant-keep, and vault-locked. The row summary is
`signedIn: {count, of, words}`; it counts confirmed sign-ins, including every computer
in the denominator. Older clients can continue to use `connection`, `actions` and the previous routes.
New integration-wide actions are in `checklistActions`; row actions may contain a token
form or be disabled with an explanatory line. A token for another computer is accepted with
`marketplace.token-copies` on both (below); without it, only on its owning computer.

POST to `kuvo/marketplace/apps/:id/sign-in`, `sign-in-again`, `try-again`,
or `sign-out` with `{computer}`. OAuth actions return a single browser page and attempt;
`status`, `finish` (paste the entire callback address), and `cancel` continue that attempt
on the computer where it began. The target makes the authorization request and retains
the verifier and grant; the initiating computer receives the callback and forwards only
the one-time authorization result to the target over the encrypted peer channel.
This is immediate peer mail in memory, not the durable mutation queue. No verifier,
client secret, or token is sent to the initiating computer. The target records a
refusal using fixed safe words (never the provider’s free-form description), and
keeps that result across a resident restart until retry or removal.
`sign-in-all` retains its start/next/skip/cancel contract and offers one sign-in at a time,
skipping computers that cannot currently sign in.

### What's missing, on the integration's row (#5571)

Rows list this computer first, then the setup's order, everywhere (`signIns`, `dots`, the walk).
`signedIn.words` is "Signed in" once every computer is (one computer: "Signed in" or "Not signed
in"), else "Signed in on 1 of 4 computers". Where some computer isn't signed in, `signedIn` adds:

- `dots` (two to five computers): `{computer,name,state,label}` in row order, `state` one of
  `signed-in`, `not-yet`, `refused`, `away` (also removed there) or `problem` (locked vault, an
  older Kuvo, still arriving); `label` names it on hover ("hetzner · Refused"), and is its
  accessible name where a client has one.
  Past five, `short` says the count instead ("1 of 8 computers"). A single computer has neither.
- `missing`: how many computers aren't signed in yet (the Not Signed In filter counts these).
- `action` `{id:"sign-in-all",title,count}` while one of them can be started from here: "Sign In on
  hetzner", "Sign In on 3 More", "Sign In on 2 Computers" (none yet), or "Reconnect on hetzner" /
  "Reconnect 2" when any was refused. It opens the integration's sheet.

The card's `pick` (two or more computers, something missing) has the sheet's words: `line`,
`go` and `goOne` (the primary button for several or one computer ticked; `{count}` and `{name}`
are filled in), and `later` ("2 more when hetzner is back"). A token integration's `pick` also has
`field` (one masked token field) and `saving` (what each computer ticked says while it's saved);
its `go` is "Save on {count} Computers". Each `signIns` row has `pick:{ticked, enabled}`: missing
computers that can be signed in from here are ticked; signed-in ones ticked
and fixed; the rest unticked and fixed. `start` takes `computers:[key]` (those ticked); the others
are `leftOut` and passed by. The walk's answer says `step` ("Signing in for mini · 1 of 3"),
`next` ("Next: lokum"), and once finished `done` ("All signed in", "2 left: refused on hetzner")
with `doneTone` (`good` or `warning`). A `start` naming other computers than a walk already
under way is refused (409).

### A token pasted once (`marketplace.token-copies`)

POST `kuvo/marketplace/apps/:id/save-token` with `{token, computers:[key]}` saves a token
integration's token on each computer named (once each). First the token is checked with the
service from this computer: MCP `initialize`, then `tools/list`, with it, at the integration's
address, within 15 seconds. A refusal (401 or 403) answers 422 ("GitHub refused this token."); a
service that can't be reached or answers otherwise answers 502 ("Couldn't reach GitHub to check
the token. Try again."). Either way the token is kept and sent nowhere. With `check: true` it's
only checked (`{checked:true}`); the save that follows within two minutes isn't checked again
here (the box remembers a digest of the token, never the token). The pick's `checking`,
`savingMany` and `savingOne` words say each step as the client goes.

A checked token is kept here as `connect` keeps one. Another computer's goes over the vault's
encrypted copy lane (`vault.copies` mail, sealed to that computer, in parts wiped once sent): a
`token` message with the integration's id and credential name, which only that computer reads.
That computer checks it with the service itself (a network or address rule there may differ),
and keeps it in its own vault as if it had been entered there, if the integration still matches
and takes a token, and answers. Nothing is written on the way, nor logged; the catalogue never
holds it.

The answer is `{computers:[{computer, name, state, words, line?, actions?, pasteAgain?}]}`:
`signed-in`, or `failed` with that computer's reason in `line`, in words naming it (away, its
vault locked, the integration not there yet, the service refusing the token there or not
reachable from there, an older Kuvo Code, no answer), a `try-again` action and `pasteAgain`. The
client keeps the pasted token only in the open sheet's masked field, until every computer ticked
has saved it or the sheet closes: Try Again sends it again; with the field empty, the row shows
`pasteAgain` in its place. The client never writes it anywhere. No line asks for anything to be
done on that computer: it may have no app. A computer without the capability is offered nothing
(its row says it can be signed in from here once its Kuvo Code updates). The per-row `sign-in`
with `{computer, token}` is checked and takes the same path. (`connect`, which apps from before
use for this computer's own token, isn't checked.)

Browse no longer has `reminders`: a computer that comes back or joins raises no prompt; its rows
say what's missing. `kuvo/marketplace/reminders/later` still answers `{dismissed:true}` for apps
from before.

Custom integrations use the remote MCP server's public initialize metadata name when
available, with `host` separately (the legacy `address` still includes the scheme and port). A server requiring authentication before it
reveals metadata uses its host as the default name; the user can rename it. POST `kuvo/marketplace/apps/:id/rename` with `{name}` changes the shared
display name, not the identity or sign-in. The existing logo route serves supported
server-provided icons. POST `kuvo/marketplace/apps/:id/remove` accepts `{scope:"here"|"all"}`.
Legacy DELETE `kuvo/marketplace/apps/:id` retains its previous all-computers
meaning without a body; it also accepts an explicit scope. A local removal never
deletes another computer's grant or the shared installation. Its row carries optional
`removedHere: true` and is excluded from what's missing and from sign-in-all until explicitly re-added.
