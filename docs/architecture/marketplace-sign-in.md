# Integration sign-ins across computers (Rust)

How an integration is signed in on every computer of a setup, how custom integrations are added and
removed, and the rules a client must follow. Field lists are in the box code (`kuvo/marketplace/*`
routes); this page keeps the rules.

## Where credentials live

- An installation is setup-wide; each computer's OAuth grant or access token is stored only in its
  own vault. OAuth refresh credentials are never copied. Never store a callback or token in shared settings.
- Signing in makes a computer's vault if it isn't made yet (not a locked one). Its key is kept as
  [vault-08.md](vault-08.md) says, so no computer needs a keyring or a login session. If the vault
  is locked or can't be made, the sign-in fails on that computer, with the reason, before the
  provider's page opens.
- The routes below need `kuvo/info.features` to name `marketplace.sign-in-all` (checklist:
  `marketplace.remote-sign-in`; pasted tokens: `marketplace.token-copies`). Older clients keep using
  `connection`, `actions` and the older routes.
- The address of the service connection determines which destinations a sign-in can use.
  For a public service, discovery, registration and token requests use a resolver that returns
  only public addresses on direct connections. When the computer uses an HTTPS proxy,
  Kuvo checks the service and destination addresses locally before asking the proxy to
  connect. The proxy's own address grants no access to local destinations.
  The sign-in page is checked before the browser takes it. A service
  on the local network can sign in there. The optional `public_only` flag stays in the local
  OAuth grant for refresh. Older versions ignore it. For a grant without it, the computer
  checks the configured service address again.

## Connections and sign-in-all

Applies to installed web integrations whose `auth` is `oauth` or `token`.

- `GET kuvo/marketplace/apps/:id/connections` returns each computer's state: `connected`,
  `not-signed-in`, `signing-in`, `refused` (the service refused an attempt or saved credential),
  `away`, `locked` (vault), `unavailable` (no reliable answer, including an older computer) or
  `waiting-for-integration` (the new installation hasn't reached that computer). `offered` lists the
  computers that can start a sign-in. It is level-triggered: read it again after an away computer
  returns, and after a restart, and offer any newly listed computer. Sign-in time is the
  credential's creation time; refreshes don't change it.
- `POST .../sign-in-all` walks the computers one at a time. The attempt belongs to the computer that
  answered `start`; send every later request there. State is in memory on that coordinator; after a
  restart or expiry, start again.
  - `start`: collects fresh statuses and offers the first computer. `current.signIn` is the OAuth
    connect response from that computer; for a token integration it is omitted and the token is
    pasted once (see below). A failed start on one computer carries its `problem`.
  - `next` (with the attempt and `computer:current.computer`): polls the coordinator, returns the
    same page while waiting, advances only after the current computer finishes. A computer that goes
    away is skipped and shows again in `offered` when back. A retried `next` for an old computer
    never advances a different one.
  - `skip`: cancels that computer's current attempt and goes on (the row says `skipped:true`; its live status is unchanged).
  - `cancel`: stops the walk and invalidates the current OAuth attempt if reachable. `cancelPending`
    names a computer where cancel couldn't be confirmed; that attempt expires after ten minutes.
    Completed sign-ins stay.
  - `start` with `computers:[key]` signs in only those ticked; the rest are `leftOut`. A `start`
    naming other computers than a walk under way is refused (409).
- OAuth runs on the target: it makes the authorization request and keeps the verifier and grant. The
  computer that opens the browser receives the callback and forwards only the one-time
  authorization result to the target as immediate peer mail in memory (not the durable queue). No
  verifier, client secret or token goes to the initiating computer. The client opens
  `current.signIn.opens` on the initiating computer and sends status, cancel and a pasted callback
  address to `current.callbackComputer`.
- Older clients and targets use the legacy path: open the page with the existing remote sign-in
  forwarding armed for `current.computer`, keep that forwarding alive for the listener's life, close
  it before the next page, and send the address straight to that computer's `.../finish` (never to
  the coordinator). The target validates address, state and attempt and exchanges the code locally.
  Token apps use that computer's `.../connect {token}`.
- A refusal is recorded with fixed safe words (never the provider's free-form text) and kept across
  a resident restart until retry or removal.
- Direct `/connect` with an explicit `computer` key must be sent to that computer, or it is refused
  before OAuth starts or a token is saved.

## The per-computer checklist

For installed, sign-in-requiring web integrations, `GET kuvo/marketplace` and `.../apps/:id` carry
`signIns` rows (computer, name, `here`, state, words, actions) and a `signedIn: {count, of, words}`
summary counting confirmed sign-ins over every computer. Row states: signed-in, not-signed-in,
signing-in, refused, away, cant-keep, waiting-for-integration, waiting-for-key, vault-locked, off.
Integration-wide actions are `checklistActions`; a row's action may carry a token form or be
disabled with an explanation. While any row is `checking`, `waiting-for-integration` or
`waiting-for-key`, the card carries `readAgainIn` (ms) and the client reads it again until that
computer has the integration and its key. A key-based integration (`auth: "vault"`) counts and
labels computers as connected, offers no sign-in actions or pick, and its rows never mention
browser sign-ins.

- POST `.../sign-in`, `sign-in-again`, `try-again`, `sign-out` with `{computer}`. OAuth actions return
  one browser page and attempt; `status`, `finish` (the whole callback address) and `cancel` continue
  it on the computer where it began.
- Rows list this computer first, then the setup's order, everywhere (`signIns`, `dots`, the walk).
  `signedIn.words` is "Signed in" once every computer is, else "Signed in on 1 of 4 computers".
  Where some computer isn't signed in, `signedIn` adds `dots` (two to five computers, with an
  accessible `label` such as "hetzner · Refused"; past five, `short` gives the count), `missing`
  (feeds the Not Signed In filter) and an `action` (`sign-in-all`, or a Reconnect wording when any
  was refused) that opens the integration's sheet.
- The card's `pick` (two or more computers, something missing) carries the sheet's words and, per
  row, `pick:{ticked, enabled}`: missing computers that can be signed in from here are ticked;
  signed-in ones are ticked and fixed; the rest unticked and fixed. The walk's answer carries the
  `step`, `next` and `done` words and a `doneTone`. The client draws these words; it doesn't invent its own.

## Off on one computer (`marketplace.turn-off`)

`POST .../turn-off` and `.../turn-on` with `{computer}` (none: the computer that answers) say whether
agents on that computer use the integration. It is one way (`switch.rs`), for the page and for
`service_change`, so the two always agree.

- Off, the sign-in stays in that computer's vault, and turning it on asks for nothing. The choice is
  a marker of that computer's own (`off-here-v1`), apart from a removal's: older versions clean up
  the sign-in of what's removed. Signing in there turns it on; a refresh of the grant doesn't.
- Agents lose its tools with their next list, in a running session too. One that still calls it, or
  calls as it's turned off, is answered in words, as a tool's error: it's turned off on this computer,
  and the user can turn it on in Marketplace (`off` in `mcp-tools-v1.json`, and the relay's own
  answer). A call under way finishes.
- Being off comes before every other state: such a computer isn't counted, isn't missing and is
  asked nothing. A sign-in that ended meanwhile is said beside it, and asked for once it's on.
- Each connected row carries `turn-off` and each off one `turn-on`, with two or more computers. The
  card's own `checklistActions` carry this computer's (`on`: its name, where there are others). A
  computer whose Kuvo is older has it disabled, with `why`. The card's `off` says where
  (`words`: "Off on hetzner") and whether that's `everywhere`; a computer that hasn't said isn't
  counted as off.
- An integration without a sign-in has rows too, on its page, with two or more computers. In the list
  the others name what's off there in the answer they already give (`local-integrations`).
- Only the computer it's for is told: one request and its answer, on the immediate peer lane. The
  answer to the client is the integration's page (`app`) and row (`row`) with the other computers as
  they last said, so nobody is asked again. A server in one computer's own settings goes through
  `turn-off-local` and `turn-on-local`, whose answer carries its `card`.
- An open page follows `GET kuvo/marketplace/turned/events` on the line: every change made by this
  computer or on it, from the page, an agent's card, another window or another computer, with the
  page and row as the answer has them. The app follows this computer's alone, whichever computer the
  page is opened for, and nothing is asked of another computer for a line. What's changed between two
  others shows when the page is next shown.
- Asked twice it's the same. A computer that's away or doesn't answer changes nothing in the client
  but what it says of it; the page is then read again, as the change may have been made.

## A token pasted once (`marketplace.token-copies`)

POST `.../save-token` with `{token, computers:[key]}` saves a token on each computer named, once each.

- The token is first checked from this computer against the service: MCP `initialize`, then
  `tools/list`, at the integration's address, within 15 seconds. A refusal (401/403) answers 422; a
  service that can't be reached or answers otherwise answers 502. Either way the token is kept and
  sent nowhere. With `check:true` it is only checked; the save that follows within two minutes isn't
  checked again here (the box remembers a digest, never the token).
- Here it is kept as `connect` keeps one. For another computer it goes over the vault's encrypted copy
  lane (`vault.copies` mail sealed to that computer, parts wiped once sent) as a `token` message that
  only that computer reads. That computer checks it itself (its network or address rules may differ),
  keeps it in its own vault as if entered there, if the integration still matches and takes a token,
  and answers. Nothing is written on the way or logged; the catalogue never holds it.
- The answer is one row per computer: `signed-in`, or `failed` with that computer's reason in `line`
  (away, vault locked, integration not there yet, token refused or unreachable from there, an older
  Kuvo, no answer), a `try-again` action and `pasteAgain`. No line asks for anything to be done
  on that computer: it may have no app.
- The client keeps the pasted token only in the open sheet's masked field, until every computer
  ticked has saved it or the sheet closes; Try Again sends it again, and with the field empty the row
  shows `pasteAgain`. It never writes it anywhere. A computer without the capability is offered
  nothing. The per-row `sign-in` with `{computer, token}` is checked and takes the same path;
  `connect` (this computer's own token, for older apps) isn't checked.
- Browse has no `reminders`: a computer that comes back or joins raises no prompt; its rows say what
  is missing. `kuvo/marketplace/reminders/later` still answers `{dismissed:true}` for older apps.

## Adding a custom web integration

`POST kuvo/marketplace/apps/custom` with `{input,title?,check:true}` returns the usual check fields
plus `duplicates` and `uncheckedComputers`.

- Duplicates compare the normalized endpoint including its path, not just the origin; catalog adds
  check too. No addition happens on an unresolved duplicate (409, same list). If the setup authority
  finds a shared entry changed meanwhile, recheck before offering the replacement again.
- A catalog add names its card's `digest`. Where the list has another entry by that ID now, nothing is
  added: 409 with `app`, its card as it is, to be looked at again. (An app from before sends none.)
- The caller chooses `duplicateAction:"use-existing", existing:<id>` (returns that entry unchanged;
  a legacy local entry stays on its computer, only replacement installs across the setup) or
  `"replace", duplicates:<the returned list>` with the original fields. Shared old entries are
  replaced together; local ones are removed on their computers only when the checked settings still
  match; any removal that can't be confirmed appears in `problems`. Unchecked computers may hold
  older entries: say their settings couldn't be checked. `GET .../apps/:id/duplicates` does the same
  for installed apps, and the same explicit decision goes to `POST .../apps/:id/add`. Recheck before
  retrying a partial replacement.
- A new web add discovers OAuth from the initialize challenge before saving. If the provider offers no
  dynamic client registration, the request is refused with key/header guidance so the user can edit
  the same form; a configured Authorization header skips discovery. The discovery client keeps IPv4
  and IPv6 in Happy Eyeballs, preferring IPv4 where the OS has no IPv6 route. Only connection
  failures before an HTTP request is sent are retried, within the existing time budget; they name the
  computer and host, and protocol or sign-in errors are reported separately. Agent tool calls keep
  their ordinary budget.
- `signInAll:true` in the add starts the fleet flow (call the start route after the add). An older
  client that names another computer in a custom add but expects the local-only OAuth reply gets
  `signInError` naming that computer, not an OAuth page for the wrong one; the integration is still
  added across the setup.
- The name is the server's public initialize metadata name when available (`host` separately; the
  legacy `address` keeps scheme and port); a server needing authentication first uses its host. 
  `.../rename {name}` changes the shared display name only, never identity or sign-in. The logo route serves supported server-provided icons.

## Removing

- `.../remove` takes `{scope:"here"|"all"}`; legacy `DELETE .../apps/:id` means all computers (it
  also accepts a scope). A local removal never deletes another computer's grant or the shared
  installation; its row carries `removedHere:true` and is left out of what's missing and of
  sign-in-all until re-added.
- All-computers removal is a shared change on the main computer, not a local disconnect. A member
  checks the main's signed commit receipt and the accepted installation revision before reporting
  success. A main advertising `marketplace.app-snapshot` attaches the signed state to its reply or
  answers an explicit refresh; with older mains the member waits for ordinary replication. A resident
  with no accepted setup can't use a leftover standalone store.
- Removed apps leave the list and free their names at once. Re-adding a removed name gives a fresh
  installation identity, so a computer that missed the removal can't use its old sign-in.

## Asked of an agent

Every agent has `service_read`, `service_add` and `service_change` (`service_tools.rs`). They run the
page's own code, and are judged by the box in every permission mode:

- **Adding** asks on a card, with the whole command or the address. By a name in Kuvo's list, by a
  public https address that answers as an MCP server, or by a command for one computer. Text with a
  key, a `{env:…}` or a `{file:…}` in it is refused before anything is kept.
- **Signing in and keys** never pass through the conversation. The card leads to Marketplace (`goes`)
  and ends by itself once the service works on the computer whose agent asked
  (`ProposalKind::settled`, looked at whenever Marketplace changes).
- **Switches** keep the sign-in. A verified request here (`kuvo_services::direct`) can turn an
  installed service off or on with Undo. Otherwise turning on or switching off a service with a
  sign-in still asks. Other services go off at once as before. A shared integration switches on
  the computer whose agent was asked. Undo follows the installed service through changes to
  its title or icon. A replacement endpoint, installation or local command invalidates it.
  Removal and new sign-ins always ask.
- A computer that's off holds its card (`holds`) until it's back. One whose Kuvo is older than
  `turn-off-local` says it needs a newer version.

## Compatibility

First-time installations and credential names keep the beta.57 format. Older members can still use
first-time installations and sign in across computers, but their status for a re-added installation
can't be confirmed until they update. An older main can commit and replicate a removal but drops the
new removal and installation markers when it rewrites the list, so missed-removal protection needs
an updated main; a valid credential is not erased merely because an older main omits the new optional field.
