# Integration sign-ins across computers (Rust)

An installation is setup-wide; each computer's OAuth grant or access token is stored only in its own vault.
OAuth refresh credentials are not copied. Sign-in prepares a computer's vault using its
existing safe-store mechanism if it has not been made yet; this is not a locked vault.
If the vault is locked or its safe store cannot be made, the sign-in fails on that computer,
before opening the provider's page. The following routes are available when
`kuvo/info.features` names `marketplace.sign-in-all`.

For installed web apps whose `auth` is `oauth` or `token` (the existing app
 detail route also says `computerSignIn:true`):

- `GET kuvo/marketplace/apps/:id/connections` → `{computers, offered}`.
  Each row is `{key, name, state, signedInAt?}`. States: `connected` (the
  computer has a credential; no known refusal), `not-signed-in`, `refused`
  (a saved credential has since been refused by the service), `away`,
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
  a token integration, `signIn` is omitted: ask for its token on that computer.
- Open `current.signIn.opens` with the existing remote sign-in forwarding
  armed for **current.computer**. Keep that addressed client alive for the
 listener lifetime, and close its forwarding before opening the next page. Forward the address directly to
  **that computer's** `POST kuvo/marketplace/apps/:id/finish` with
  `{attempt:current.signIn.attempt,address}`. A local browser can finish
  directly when it is on that computer; otherwise #923's callback forwarding
  or Paste the Address Instead supplies the address. The target validates
  the address/state/attempt and exchanges the code locally. Never send the
  callback or token to the coordinator or store either in shared settings.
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
To start the new fleet flow instead of the old local-only OAuth flow, send
`signInAll:true` in the custom add request and call the start route after add.
Older clients that supply another computer in a custom web add but expect the
local-only OAuth reply get `signInError` naming that computer, not an OAuth page
for the wrong computer. The integration itself is added across the setup. Direct `/connect` requests
with an explicit `computer` key must be sent to that computer, otherwise they
are refused before starting OAuth or saving a token.

Removal is a shared change on the main computer, not a local disconnect. A member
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
