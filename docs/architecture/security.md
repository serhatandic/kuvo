# Security: what's public, and what protects it

Who could attack each part of Kuvo that the internet can reach, what's at stake, and what stands in
the way today. Paths are from the repo root. The server steps that go with it (Cloudflare, nginx,
container caps, backups) live in `relay/nginx/`, `account/nginx/` and the compose files.

## The surfaces

| Surface | Who, and how | At stake | What protects it today |
| --- | --- | --- | --- |
| **Relay** (`relay/`, `link.kuvo.run` behind Cloudflare; `kuvolink.porigam.com.tr` direct, for older apps) | Anyone: floods of connections or messages, devices that never read, junk frames, lease spam, guessing addresses | Every computer's reach to every other; the shared server's memory and disk | A secret proves an address (`relay/src/relay.ts:289-291`); payloads are end-to-end Noise, never read here. Per connection: a rate bucket (`:313`), 65,600-byte messages (`:164`), a backlog cut at 8 MB (`:334`), a line that doesn't move for three checks dropped (`:198`). Overall: 96 MB waiting (`:235`), 64 connections per address and 10,000 in all, IPv6 by /64 (`:271`), HTTP requests within 15 s (`:140`). Leases are Ed25519-signed (`relay/src/leases.ts:88`), within 30 s (`:84`), roster-checked (`:97`), not replayable (`:113`), 20 new setups an hour per address and 100,000 in all (`:102-107`). The retired phone app's registrations and pushes are dropped unread (`relay/src/relay.ts:350`). Logs carry counts only. |
| **Health** (`/health`) | Anyone: polling | Little | Answers `ok`, no state; nginx rate limit. |
| **Account service** (`account/`, `api.kuvo.run`) | Anyone: code guessing, mail bombing, waitlist spam, forged or replayed webhooks; a stolen admin key | Accounts, sessions, payments state, people's emails | 8-character codes, 5 wrong tries, 10 minutes (`account/src/crypto.ts:16`, `account/src/signin.ts:12-14`); per-email, per-inbox-a-day and per-IP limits (`account/src/rate-limits.ts:10-19`); sessions stored hashed (`account/src/sessions.ts:34`); Creem webhooks HMAC-checked, repeats ignored, state only read back from Creem, one read-back per subscription at a time (`account/src/creem.ts:195`, `account/src/billing.ts:432`); admin by a constant-time bearer key (`account/src/app.ts:74`); 64 KB bodies, JSON only as JSON (`account/src/http.ts:7`, `account/src/app.ts:62`); nginx: Cloudflare only, per-route limits (`account/nginx/kuvo-account.conf`). Mail goes out through Resend from `mail.kuvo.run`. |
| **Rented computers** (boat.dev machines; `sandbox-broker.kuvo.run`) | A renter with root on their machine: reaching other renters, the account API, mail servers; replaying or forging claims and heartbeats | Other renters' machines; the account service; our boat account and its standing | boat enforces each machine's network on the host: a names-only outbound allowlist (80 and 443 only), inbound from boat only, no account secrets (`account/src/boat.ts`); allowlists with IPs, `*` or the account API's name are refused (`account/src/config.ts`, `parseBoat`). The broker name passes only a rental's claim and heartbeat, in nginx (`account/nginx/kuvo-sandbox-broker.conf`) and in the service (`BROKER_ROUTE`, `account/src/app.ts`); a claim is single-use, 30 minutes, bound to one key; heartbeats are proved with that key and a monotonic nonce (`account/src/rentals.ts`). The service's boat key has no command, file or network scopes. The owner's main computer enrolls only rentals whose hold it took itself and removes only computers it invited as rentals (`box/crates/kuvo-box/src/serve/account_plans.rs`), so the service alone can't add or remove someone's computers. What must still be checked on boat itself: `account/README.md`, "Isolation". |
| **The server** (one VPS, shared with other production apps) | Anyone: floods at its address, scans; anyone who breaks into one container | The other apps; every service's data | SSH only over the VPN. Each Kuvo service in its own container: no capabilities, no new privileges, read-only root, capped CPU, memory and processes, no host port (`relay/docker-compose.yml`, `account/docker-compose.yml`). Account database backed up daily, age-encrypted, off the machine. |
| **Each computer's box** (Rust, `box/crates/`) | Someone with a join code or a pairing link; someone on the network path of an SSH add; someone who controls the update feed; a local process | Everything on that computer, and the setup | Join codes: 192-bit, only the hash kept, 15 minutes (`box/crates/kuvo_setup/src/installer.rs:64,175`). Pairing: a box answers only keys it paired (`box/crates/kuvo_peers/src/session.rs:293`). SSH add: a new host's fingerprint shown and trusted only on the person's word, a changed key refused (`box/crates/kuvo_setup/src/ssh/connect.rs:146-170`). Updates: Ed25519 over the manifest with pinned keys (`box/crates/kuvo_keeper/src/manifest.rs:16,111-133`), every file by SHA-256 (`box/crates/kuvo_keeper/src/staging.rs:109`), only a newer version taken, from the feed or a peer (`box/crates/kuvo-box/src/updates.rs:764,874`). The app's line: loopback only (`box/crates/kuvo_server/src/resident.rs:74`), a constant-time token in a private file (`box/crates/kuvo_server/src/local.rs:173`), 64 MB bodies (`:40`). Paired devices reach routes only under a pairing that's still current (`box/crates/kuvo_peers/src/session.rs:293`); computers' ordinary mail requires the roster address and its matching key (`box/crates/kuvo_peers/src/relay.rs`). |
| **Website and downloads** (`www.kuvo.run` on Vercel; downloads from GitHub Releases) | Someone who takes over the GitHub or Vercel account, or the domain | Everyone who installs | Account security of those three; the box's own updates are separately signed (above). |

## Gaps

| # | Gap | Severity | Fix | State |
| --- | --- | --- | --- | --- |
| 1–7 | Relay (part 1): a line that never reads kept for good; memory waiting bounded per device only; setup leases and push phones without end; IPv6 counted by address; no overall connection cap; slow HTTP kept 5 minutes, a full disk crashing it | High–Low | Stuck lines dropped; a 96 MB budget; 20 new setups (and phones) an hour per address, 100,000 setups; IPv6 by /64; 10,000 connections; 15 s requests, saves retried | Done |
| 8 | `porigam.com.tr` can't go behind Cloudflare, so while older apps use it floods can skip Cloudflare | Medium | `link.kuvo.run` proxied; boxes point at it (below); the old name rate-limited until older apps are gone | Server steps written; box change not made |
| 9 | Cloudflare without `CF-Connecting-IP` makes everyone a few Cloudflare addresses, locked out by per-address limits | High (if done wrong) | `real_ip` in the same change as the orange cloud | In the server steps |
| 10 | Cloudflare's bot checks can challenge Kuvo's own clients, which aren't browsers | Medium | Bot Fight Mode off, Browser Integrity Check off for the Kuvo hosts | In the server steps |
| 11 | Account: `/v1/admin` is on the internet behind one bearer key | Medium | Cloudflare Access (free, email one-time pin) in front of `/v1/admin` | In the server steps |
| 12 | Account restore copied the database in as root; the service (uid 1000) couldn't write it | Low | Restore as the container's user; drilled in `account/test/ops.test.ts` | Done |
| 13 | Box: SSH add trusts a new host's key on first use | Low | Already so: `accept-new` only probes into a scratch file; the add shows the fingerprint and waits for Trust (conformance `ssh-adding`) | Done |
| 14 | Box: the app's line read a whole body with no size cap; needs the token | Low | 64 MB, refused with why (413) before or while reading | Done; the TypeScript box has it too (`box/src/link/server/serve.ts:57`), until 0.8 |
| 15 | Updates: one pinned signing key for every computer | Medium | A second, offline key pinned now (below) | Code ready; offline public key must be filled before release |
| 16 | Rented computers: isolation rests on boat enforcing each machine's allowlist and inbound policy on the host. Unverified: whether boat matches allowlisted names by IP, SNI or Host (names on Cloudflare or Fastly could then open every site there, or front api.kuvo.run), whether port 25 is closed, and whether machines share outbound addresses (shared per-address limits on the relay and broker) | High (until checked) | Built: a names-only allowlist that refuses IPs, `*` and the account API's name; the broker host passes only claim and heartbeat; the service and nginx refuse those routes elsewhere. To do: the checks in `account/README.md`, "Isolation", on boat itself before sales | #5065 acceptance |
| 17 | Downloads: GitHub and Vercel accounts are the root of trust for a first install | Medium | Hardware-key 2FA on both, and on the domain registrar; signed or notarized installers on every system; checksums signed with the release key | Open |
| 18 | Relay: push kinds stay open for the retired phone app | Low | Closed (user 11-28): dropped unread, never kept or answered; APNs settings gone | Done |
| 19 | nginx access logs keep visitors' addresses | Low | A short retention for the Kuvo hosts' logs | In the server steps |
| 20 | Account: Creem read-backs could land out of order (a slow answer from before a refund) and bring an ended sandbox back | High | One read-back per subscription at a time, so the last applied is Creem's latest | Done |
| 21 | Account: one inbox could get 480 codes a day, and a waitlist link every 10 minutes, from many IPs | Medium | 10 codes a day per inbox; the waitlist mails nothing at sign-up (single opt-in, user 12-01) | Done |
| 22 | Account: the website's waitlist form changed a member's plan, and said whether an address was on the list | Medium | The same answer, as fast, for every address; a website join only adds an address not on the list and mails nothing | Done |
| 23 | Account: a trialing subscription made a sandbox before any payment | Low | A sandbox only once Creem says `active` | Done |
| 24 | Account: JSON was read whatever its type, so any site's form could post a join; its pages could be framed | Low | `application/json` only; pages with a strict CSP and no referrer | Done |
| 25 | Account: sessions never expire; Turnstile is optional | Low | An idle expiry; require `TURNSTILE_SECRET` in production | User's decision |
| 26 | Box: junk mail from an unknown address was tried against every roster key | Low | Address-indexed lookup in `kuvo_peers/src/relay.rs`: no roster key trials for unknown addresses, one for known addresses. A released beta.1 direct enroller may have no address yet; only those keys get a shared probe at most once a second, until their address is learned. Learned addresses are removed with the enrollment. | Done |
| 27 | Account: single opt-in (user 12-01): anyone can put a stranger's address on a list, which then gets that list's one mail (with an unsubscribe link), or the sandbox waitlist's room mail. The unsubscribe link holds the address (encoded) and is signed with `SIGNIN_SECRET` | Low | Turnstile and 10 joins per IP every 15 minutes; one mail per list; nginx keeps no log of `/v1/unsubscribe` | Accepted |
| 28 | Box: on Linux and a Mac without Kuvo Helper the vault's key is a file the box's account can read (`box/vault/unlock.key`, #5573), so an agent running as that account could read it and every value. Before, the same held for an unlocked Secret Service on a Linux desktop; a Mac's Keychain asks per program | Medium | Accepted (user 12-06): Kuvo takes no measures against an agent you run in Full Access, which can do anything your account can (below, "The vault"). Built (#5588): the key file is refused with a second name; Kuvo's browser never opens it; values never go to another computer but as sealed copies; the app asks Touch ID or Windows Hello before showing one | Accepted |

## The vault: what is and isn't protected

Kuvo treats your account on each computer as the line it protects. The vault keeps values sealed
on disk with a key that never leaves the computer, hands bots only what you let them use (filled in
or signed for, never given), and keeps a value off the relay except as a copy sealed to one of your
computers.

**What's protected (#5588):**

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
  sign-ins Kuvo keeps for agent accounts you added and the engine's, integration and bot keys, and
  the browser's own profile (`box/crates/kuvo_store/src/secret_places.rs`, compared on the real
  path and on the disk, so another spelling of the same folder is the same place). The page in
  its place says why. Not covered: an agent's own first sign-in outside Kuvo's folder (`~/.claude`,
  `~/.codex`), and a hard link to a secret file made elsewhere by something running as you.
- **A tampered key file, found when the vault opens.** `unlock.key` is refused if its owner or
  permissions change, if it's a link, or if it has a second name (a hard link): the vault stays
  locked and unchanged, and Settings › Vault says what to do. This finds tampering when the vault
  is opened; it can't stop something running as you from reading the file meanwhile. Kuvo itself
  never links it (the file is moved into place).

**What isn't:** a program running as your account, including a coding agent in Full Access, can
do anything your account can: read the key file and `run/`, start its own browser or tools, or
talk to Kuvo as the app does. Kuvo takes no measures against hostile agents (the user's decision,
12-06); choose an agent's mode, and what you run, with that in mind. Root, other accounts with
access to yours, and a stolen unlocked disk are out of scope too.

## A second update key (gap 15)

Every Rust box checks a list of pinned Ed25519 keys (`UPDATE_KEYS`,
`box/crates/kuvo_keeper/src/manifest.rs`). An empty `OFFLINE_UPDATE_KEY` slot is not a trusted key;
fill it with the user's offline public key before 0.8 ships. Lose or leak the release key, and the
offline key lets a newer release replace it without a reinstall.

- **The key:** the user makes a second key on a computer that never goes online (or a hardware
  key), keeps the private half offline in two places, and hands over only the public half.
- **Pinning:** all Rust release verification paths use the same pins, including offline media,
  repair, the feed, peer offers and SSH installation. The envelope names its key, so the feed is
  unchanged. Tests sign with throwaway keys. The frozen TypeScript bridge keeps its original key;
  finish the switch to Rust using that key before relying on offline rotation.
- **Use:** releases stay signed with the release key. The offline key signs only a rotation: a
  newer release pinning a new release key beside the offline key. A new offline key is pinned the
  same way, signed by the old one. Keep the old offline pin alongside the new one during this
  transition: the installed release's own signature must remain verifiable for repair and SSH
  installation. The next newer release, signed by the new offline key, removes the old pin.
  Removing a pin is how a rotation revokes it; do not reuse a version number.
- **Limits:** a leaked release key still works on a computer until the rotation reaches it, so a
  rotation ships at once.

## Moving the relay to `link.kuvo.run`

Both names reach the same relay process and data, so computers on either name keep reaching each
other. When the user says go, these point at the new name: the Rust box's default
(`box/crates/kuvo-box/src/serve.rs:65`), the move from the old Mac app
(`box/crates/kuvo_move/src/mac/preferences.rs:72`), and each computer's saved relay URL, which join codes and pairing
links carry on to new computers. The old name stays served, rate-limited, until no released app uses
it.
