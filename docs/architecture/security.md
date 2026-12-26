# Security: what's public, and what protects it

Who could attack each part of Kuvo that the internet can reach, what's at stake, and what stands in
the way. Paths are from the repo root; limits and constants live in the code named. The server steps
(Cloudflare, nginx, container caps, backups) live in `relay/nginx/`, `account/nginx/` and the compose files.

## The surfaces

| Surface | Who, and how | At stake | What protects it |
| --- | --- | --- | --- |
| **Relay** (`relay/`, `link.kuvo.run` and the older `kuvolink.porigam.com.tr`, both behind Cloudflare) | Anyone: floods, devices that never read, junk frames, lease spam, guessing addresses | Every computer's reach to every other; the shared server's memory and disk | A secret proves an address (`relay/src/relay.ts`); payloads are end-to-end Noise, never read here. Per connection: a rate bucket, a message size cap, a backlog cap, a stuck line dropped. Overall: a memory budget, per-address and total connection caps, IPv6 counted by /64, HTTP requests within 15 s. Leases (`relay/src/leases.ts`) are Ed25519-signed, fresh, roster-checked, not replayable, and limited to 250,000 records with a warning halfway. First claims alone count toward the hourly and daily limits per IPv4 or IPv6 /64 and the daily IPv6 /48 limit. Keeping even an expired first lease preserves its signing roster and Work Queue number floor for returning computers. A relay that lies about who holds one can pick among the setup's own computers, never bring in another: a computer follows, and is removed or erased by, only one its setup's signed lists name and that it doesn't know was removed (`checkpoint::vouched`). A computer accepts ordinary numbered mail only above the last number it remembers for that sender. See [Mail between computers](#mail-between-computers) for the limits. A dishonest relay together with a removed computer can still mislead a computer that was off then and hasn't heard of the removal. The retired phone app's registrations and pushes are dropped unread. Logs carry counts only. |
| **Health** (`/health`) | Anyone: polling | Little | Answers `ok`, no state; nginx rate limit. |
| **Account service** (`account/`, `api.kuvo.run`) | Anyone: code guessing, mail bombing, waitlist spam, forged or replayed webhooks; a stolen admin key | Accounts, sessions, payment state, emails | Each sign-in challenge lasts ten minutes with five tries and one use. Another request leaves it valid. Beyond the shared mail allowance, each IPv4 address or IPv6 /48 with no send in that flow in 24 hours still gets one, up to 30 per inbox in 24 hours across flows (`account/src/signin.ts`). Other address limits use IPv4 or IPv6 /64 in both nginx and the services. Sessions stored hashed; Creem webhooks HMAC-checked, repeats ignored, state only read back from Creem, one read-back per subscription at a time; admin by a constant-time bearer key; small bodies, JSON only as JSON; nginx: Cloudflare only, per-route limits. Mail goes out through Resend from `mail.kuvo.run`. |
| **Rented computers** (boat.dev machines; `sandbox-broker.kuvo.run`) | A renter with root on their machine: reaching other renters, the account API, mail servers; replaying or forging claims and heartbeats | Other renters' machines; the account service; our boat account | boat enforces each machine's network on the host: a names-only outbound allowlist (80 and 443), inbound from boat only, no account secrets (`account/src/boat.ts`); allowlists with IPs, `*` or the account API's name are refused (`account/src/config.ts`, `parseBoat`). The broker name passes only a rental's claim and heartbeat, in nginx and in the service (`BROKER_ROUTE`); a claim is single-use, short, bound to one key; heartbeats are proved with that key and a monotonic nonce (`account/src/rentals.ts`). The service's boat key has no command, file or network scopes. The owner's main computer enrolls only rentals whose hold it took itself, and only as many as the person chose there: each checkout started on it opens that many places, one that joined uses its place up for good, and an open place shuts after 30 days. A sandbox given without a sale (a grant) takes the same checkout, so its place is opened there too. Taking an ended plan again opens one place, unless its sandbox is known to be in the setup. A computer known to be a sandbox (invited as one, or listed as one by the service) can't start a checkout on the main computer. It removes only computers it invited as rentals (`box/crates/kuvo-box/src/serve/rental_places.rs`, `account_plans.rs`). So the service alone can't add or remove someone's computers. **What's left:** a rented machine makes its own key and the service passes it on, and only the service says what was paid. So whoever controls the service could name a machine of their own for each place opened in the last 30 days that no sandbox has taken yet, also of a checkout nobody paid, one that was canceled, or a plan taken again. It then is a computer of that person's setup, as the sandbox would be, and may do what those do. |
| **The server** (one VPS, shared with other production apps) | Anyone: floods, scans; anyone who breaks into one container | The other apps; every service's data | SSH only over the VPN. Each Kuvo service in its own container: no capabilities, no new privileges, read-only root, capped CPU, memory and processes, no host port. Account database backed up daily, age-encrypted, off the machine. |
| **Each computer's box** (`box/crates/`) | Someone with a join code or a pairing link; someone on the network path of a 0.7.2 computer's update over SSH; someone who controls the update feed; a local process | Everything on that computer, and the setup | Join codes: 192-bit, only the hash kept, short life (`kuvo_setup/src/installer.rs`). Pairing: a box answers only keys it paired, and paired devices reach routes only under a pairing still current (`kuvo_peers/src/session.rs`). A 0.7.2 computer's update over SSH: only a host key already trusted, a new or changed one refused (`kuvo_setup/src/saved_over_ssh/transport.rs`). Updates: Ed25519 over the manifest with pinned keys, every file by SHA-256, only a newer version taken, from the feed or a peer (`kuvo_keeper`, `kuvo-box/src/updates.rs`). The app's line: loopback only, a constant-time token in a private file, 64 MB bodies (`kuvo_server`). Computers' ordinary mail requires the roster address and its matching key (`kuvo_peers/src/relay.rs`). |
| **Links pasted in Marketplace** (`kuvo_services/src/skills/{web,look,archive}.rs`) | Whoever wrote the page, repository or ZIP behind a link: reaching the person's own network through the box, filling its memory or disk, writing outside a skill's folder, passing a skill off as another | That computer, its network, the skills every agent gets | Nothing on a page is ever run; from a page only links to repositories are followed (3 steps, 6 repositories, 45 s in all). HTTPS only, private and local addresses refused at each connection and each of at most 5 redirects; pages up to 3 MB, ZIPs up to 40 MB and 20,000 entries, unpacked in memory with paths out of the folder and links refused. Adding is always the person's press, fetches the commit or the ZIP digest they saw, and never replaces a skill. |
| **The Marketplace list** (`api.kuvo.run/v1/marketplace/signed`, `kuvo_services/src/marketplace/catalog.rs`) | Someone who can change what that address answers, or what a computer kept of it | The integrations, bots and skills offered on every computer | Signed with a key of its own ([below](#the-marketplace-lists-key)), checked before anything in it is read and again at each start; never an older revision. An add names the digest of the entry as it was shown, also from another computer and on an agent's card: one that changed isn't added until it's looked at again. |
| **Website and downloads** (`www.kuvo.run` on Vercel; downloads from GitHub Releases) | Someone who takes over the GitHub or Vercel account, or the domain | Everyone who installs | Account security of those three; the box's own updates are separately signed (above). |

## Mail between computers

The sender puts a number inside the seal. The receiver checks it before dispatch
(`kuvo_peers/src/relay/door.rs`). A peer can help the sender recover a lost counter with
`heardUpTo` only if the sender still has room to send and reserve numbers for a restart.
[Message delivery](message-delivery.md#mail-between-computers) describes the bound and when numbers reach disk.

- **After a crash**, the receiver can forget changes from roughly the last ten seconds and older
  status reports. This includes the first evidence that a peer numbers its mail. If the database is
  lost, late or unwritable, the gap can be longer. With no record for a sender the receiver accepts
  numbers newer than a day ago, and accepts unnumbered mail until it sees a number.
- **Beta 104 and earlier** send no numbers. After a real rollback, a later unnumbered status report
  reopens delivery. Dated mail at or before the last recorded date of numbered mail stays blocked.
  If the sender's clock is set back, the receiver can refuse genuine dated mail for up to a day.
  Later dates can repeat. **Undated mail, including `vaultCopies`, can still count again** until
  the peer resumes numbering. A receiver that itself runs the old version also misses the numbers
  sent while it was on that version.
- Signed update parts travel without numbers. Mail held for a rented computer has separate
  checks on each operation.

## Open gaps

Closed gaps are not listed: the surfaces above say what holds today.

| Gap | Severity | Fix / state |
| --- | --- | --- |
| Rented computers: isolation rests on boat enforcing each machine's allowlist and inbound policy on the host. Unverified: whether boat matches allowlisted names by IP, SNI or Host (names on Cloudflare or Fastly could then open every site there, or front api.kuvo.run), whether port 25 is closed, and whether machines share outbound addresses (shared per-address limits on the relay and broker) | High until checked | Built: the names-only allowlist, the broker host, route refusal elsewhere. To do: the checks in `account/README.md`, "Isolation", on boat itself before sales |
| Downloads: GitHub and Vercel accounts are the root of trust for a first install | Medium | Hardware-key 2FA on both and on the domain registrar; signed or notarized installers on every system; checksums signed with the release key. Open |
| Cloudflare in front of Kuvo hosts: without `CF-Connecting-IP` (`real_ip`) everyone looks like a few Cloudflare addresses and per-address limits lock them out; its bot checks can challenge Kuvo's clients, which aren't browsers | High if done wrong | `real_ip` in the same change as the orange cloud; Bot Fight Mode and Browser Integrity Check off for the Kuvo hosts (in the server steps) |
| Account: `/v1/admin` is on the internet behind one bearer key | Medium | Cloudflare Access (email one-time pin) in front of it (in the server steps) |
| nginx access logs keep visitors' addresses | Low | Short retention for the Kuvo hosts' logs (in the server steps) |
| Account: sessions never expire (`account/src/sessions.ts`); Turnstile is optional (no `TURNSTILE_SECRET` means no human check) | Low | An idle expiry; require the secret in production. The user's decision |
| Account: single opt-in: anyone can put a stranger's address on a list, which then gets that list's one mail (with an unsubscribe link) or the sandbox waitlist's room mail. The unsubscribe link holds the address (encoded) and is signed with `SIGNIN_SECRET` | Low | Accepted: Turnstile, per-IP join limits, one mail per list, nginx keeps no log of `/v1/unsubscribe` |
| Box: on Linux and a Mac without Kuvo Helper the vault's key is a file the box's account can read (`box/vault/unlock.key`), so an agent running as that account could read it and every value (a Mac's Keychain asks per program) | Medium | Accepted: Kuvo takes no measures against an agent you run in Full Access, which can do anything your account can (see "The vault"). Built: the key file is refused with a second name; Kuvo's browser never opens it; values leave a computer only as sealed copies; the app asks Touch ID or Windows Hello before showing one |

## The vault: what is and isn't protected

Kuvo treats your account on each computer as the line it protects. The vault keeps values sealed
on disk with a key that never leaves the computer, hands bots only what you let them use (filled in
or signed for, never given), and keeps a value off the relay except as a copy sealed to one of your
computers.

**What's protected:**

- **Another person at your computer.** Showing or copying a saved value in the app asks Touch ID,
  an Apple Watch or the Mac's password, or Windows Hello where it's set up, once for five minutes;
  the approval ends when the screen locks or the app quits. Where the computer has no such check
  (Linux, a Windows PC without Hello, a Mac without a password) the value shows without one.
- **The relay, and your other computers.** A value goes between computers only as a vault copy:
  Noise_K-sealed peer mail to that one computer, then sealed again in its own vault
  ([vault-08](vault-08.md), "What a value travels in between computers"). The route that answers
  values answers only the app on its own computer; a paired app or another computer is refused.
- **Kuvo's browser.** It never opens Kuvo's own secret files by `file://`, also through a link on
  a page, a redirect or a shortcut (a symbolic link), whatever the conversation's mode: the vault,
  `run/` (the app's line password, the link's keys), the desktop app's pairing identity, the
  sign-ins Kuvo keeps for agent accounts you added and OpenCode's, integration and bot keys, and
  the browser's own profile (`box/crates/kuvo_store/src/secret_places.rs`, compared on the real
  path and on the disk, so another spelling of the same folder is the same place). The page in
  its place says why. Not covered: an agent's own first sign-in outside Kuvo's folder (`~/.claude`,
  `~/.codex`), and a hard link to a secret file made elsewhere by something running as you.
- **A tampered key file, found when the vault opens.** `unlock.key` is refused if its owner or
  permissions change, if it's a link, or if it has a second name (a hard link): the vault stays
  locked and unchanged, and Settings › Vault says what to do. This finds tampering when the vault
  is opened; it can't stop something running as you from reading the file meanwhile. Kuvo itself
  never links it (the file is moved into place).
- **Git the box runs by itself** never runs a program a repository's settings name (hooks,
  fsmonitor, pager, diff programs, signing, credential helpers, ssh or ext transport) and reaches
  only repositories at a local path; only what the user asks for runs hooks and filters.
  `git write-tree` counts as a write: it reads the repository's settings first, because a hook
  named there or a clean filter would run on it (Undo snapshots and worktree saves use it).
- **`KUVO_VAULT_AGENTS`** turns on the old single-field browser fill only in an isolated test home
  with a test vault store; a real box ignores it, so a line in a shell profile cannot open the
  vault to agents.

**What isn't:** a program running as your account, including a coding agent in Full Access, can
do anything your account can: read the key file and `run/`, start its own browser or tools, or
talk to Kuvo as the app does. Kuvo takes no measures against hostile agents (the user's decision);
choose an agent's mode, and what you run, with that in mind. Root, other accounts with access to
yours, and a stolen unlocked disk are out of scope too.

## Update keys

Every Rust box checks a list of pinned Ed25519 keys (`UPDATE_KEYS`,
`box/crates/kuvo_keeper/src/manifest.rs`): the release key and an offline key. Lose or leak the
release key, and the offline key lets a newer release replace it without a reinstall.

- **Pinning:** all Rust release verification paths use the same pins: offline media, repair, the
  feed, peer offers and the update of a released computer over SSH. The envelope names its key, so the feed is unchanged.
  Tests sign with throwaway keys. The stored bridge pack keeps its original key.
- **Use:** releases are signed with the release key. The offline key (private half kept offline, in
  two places) signs only a rotation: a newer release pinning a new release key beside the offline
  key. A new offline key is pinned the same way, signed by the old one. Keep the old offline pin
  beside the new one during the transition: the installed release's own signature must stay
  verifiable for repair and for that update over SSH. The next newer release, signed by the new offline
  key, removes the old pin. Removing a pin is how a rotation revokes it; never reuse a version number.
- **Computers that were away:** a version knows only the keys it was built with, so the release that
  pins a new key is signed with one that every version before it knows (the release key, or the
  offline key where the release key is lost), and stays for good, with all its files, at the
  addresses those versions read. What the new key signs goes out under new names, which that release
  is the first to read, never in the feeds the versions before it read: a computer that comes back
  after years finds a release it can check, takes it, and goes on from there. 0.8.0 did the same with
  `boxes.json` and `boxes-current.json` ([two feeds](../releases.md#two-feeds)). Where the old
  release key leaked, the same holds with the offline key's signature. The Mac app's Sparkle key has
  a feed of its own and the same rule.
- **Limit:** a leaked release key still works on a computer until the rotation reaches it, so a
  rotation ships at once.

## The Marketplace list's key

`MARKETPLACE_KEY` (`box/crates/kuvo_keeper/src/marketplace_key.rs`) signs the Marketplace list and
nothing else; the release key signs no list. The offline update key is taken too, so a lost or leaked
one is replaced as above: a release pins the new one, and until then lists are signed with the
offline key ([in which order](../../account/README.md#marketplace-list)). The key's private half is an
API key in the owner's Vault, made with `scripts/make-marketplace-key.sh` and used by
`scripts/marketplace-list.mjs` through `vault_run`; the server only holds signed files ([publishing](../../account/README.md#marketplace-list)).

- Until the owner makes it, a test key without a private half is pinned, and no release can be made:
  `scripts/release.sh` and `scripts/rust-release.sh` stop, the box doesn't compile with a version,
  and a built program that holds the test key isn't packaged. Nor is there one until the pinned key
  has signed a list (`scripts/marketplace-pin.sh`), so a key nobody has is never released.
- **What's signed** is what's committed, as its sources make it, with a revision above the published
  one, and the day it was signed. Whoever controls the address can still hold a list back; the day
  is there for a later version to say so.
- **Without a digest** an add is still taken from an app or computer from before digests, as this
  computer's list has the entry (`as_shown`, COMPAT). The list it comes from is signed either way.

## Short setup codes

The main issues its usual 15-minute invitation. The computer serving the app keeps it in memory
behind a random ticket bound to the setup and epoch. It gives the relay a SHA-256 lookup digest
and a separate random owner token. Eleven independent symbols from 31 possibilities give 54.5
bits. A twelfth checks the weighted sum modulo 31. A single changed symbol or a transposition
of two different symbols fails locally. More than one error can pass the check.

The first claim fixes the applicant key. The joining computer authenticates its key, name and
system with HMAC-SHA256 keyed by the code. The relay supplies the source IP. Names and systems
are self-reported, and an address can belong to a whole network. Compare the six digits derived
from the applicant key on both screens. Approval checks the same request facts again, has the main
save the approved key with its invitation, and then sends the invite via Noise K to that key, using
the short code as prologue. The joining computer checks
the invite and proceeds through the existing main’s membership checks. The relay can refuse
service. A compromised endpoint, deliberately approving a stranger or entering a code from a
stranger can still grant access.

### Who an invitation lets in

The main decides at enrollment, from its own record (`approved` in `installerInvites`, `run/link.json`).
It's set once and never changed:

- **A setup code:** the approved applicant key. Someone else with the invitation is refused.
- **A sandbox:** the key it claimed with, given when this setup asks the main for its invitation.
  The account service names that key, for a sandbox this setup paid for.

An invitation without a record is refused, whoever made it. The refusal comes before the applicant
binds a claim, so a new code works there at once. Unlinking a computer ends every invitation nobody
has used yet, as that computer may have asked for it or said whom it lets in. The record ends with the invitation (15 minutes
unused, 24 hours once a key is bound to it). It isn't replicated and names the main's epoch, so it
doesn't outlive a change of main. A member is trusted to say what was approved on it: it's one of the
person's computers and could become the main. A released Mac's machine is brought in by the main itself
over SSH (`bring_machine`), without an invitation.

“Your other computers can start work here” is a preference among trusted computers and leaves messages, moves and shared settings available.

The desktop asks its local box to join. The box keeps the poll secret and the decrypted
invitation in memory. It uses its current public key, so the comparison number can repeat
on that computer. The terminal installer does the same on a computer with work of its own that was
never in a setup, and makes a new key on any other. It checks standalone membership again after approval and before adopting
the signed roster. The setup owner writes the claim, roster and activation through the same
storage path as other setup changes, including the Mac’s Keychain overlay. Closing the window
leaves the request running. A box restart loses the in-memory request.

## The relay names

`link.kuvo.run` (behind Cloudflare) is the default in new boxes (`DEFAULT_RELAY` in
`box/crates/kuvo_setup/src/lib.rs`). The old name `kuvolink.porigam.com.tr` uses the same Cloudflare-only HTTPS configuration (`relay/nginx/kuvo-link.conf`). Both names reach the same relay process and data, so computers
on either keep reaching each other, and each computer's saved relay URL (carried on by join codes
and pairing links) keeps working. The old name stays served, rate-limited, until no released app uses it.
A box moves a saved old default address to `link.kuvo.run` when it starts; an address the person chose stays as it is.
