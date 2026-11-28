# Security: what's public, and what protects it

Who could attack each part of Kuvo that the internet can reach, what's at stake, and what stands in
the way today. Paths are from the repo root. The server steps that go with it (Cloudflare, nginx,
container caps, backups) live in `relay/nginx/`, `account/nginx/` and the compose files.

## The surfaces

| Surface | Who, and how | At stake | What protects it today |
| --- | --- | --- | --- |
| **Relay** (`relay/`, `link.kuvo.run` behind Cloudflare; `kuvolink.porigam.com.tr` direct, for older apps) | Anyone: floods of connections or messages, devices that never read, junk frames, lease and registration spam, guessing addresses | Every computer's reach to every other; the shared server's memory and disk | A secret proves an address (`relay/src/relay.ts:313-316`); payloads are end-to-end Noise, never read here. Per connection: a rate bucket (`:340`), 65,600-byte messages (`:189`), a backlog cut at 8 MB (`:359`), a line that doesn't move for three checks dropped (`:223`). Overall: 96 MB waiting (`:252`), 64 connections per address and 10,000 in all, IPv6 by /64 (`:296`), HTTP requests within 15 s (`:167`). Leases are Ed25519-signed (`relay/src/leases.ts:88`), within 30 s (`:84`), roster-checked (`:97`), not replayable (`:113`), 20 new setups an hour per address and 100,000 in all (`:102-107`). Pushes only from a phone's own senders (`relay/src/relay.ts:426`), 20 new phones per address an hour (`:379`). Logs carry counts only. |
| **Health** (`/health`) | Anyone: polling | Little | Answers `ok`, no state; nginx rate limit. |
| **Account service** (`account/`, `api.kuvo.run`) | Anyone: code guessing, mail bombing, waitlist spam, forged webhooks; a stolen admin key | Accounts, sessions, payments state, people's emails | 8-character codes, 5 wrong tries, 10 minutes (`account/src/crypto.ts:16`, `account/src/signin.ts:12-14`); per-email and per-IP limits (`account/src/rate-limits.ts:9-14`); sessions stored hashed (`account/src/sessions.ts:34`); Creem webhooks HMAC-checked, repeats ignored (`account/src/creem.ts:193`); admin by a constant-time bearer key (`account/src/app.ts:72`); 64 KB bodies (`account/src/http.ts:7`); nginx: Cloudflare only, per-route limits (`account/nginx/kuvo-account.conf`). Mail goes out through Resend from `mail.kuvo.run`. |
| **The server** (one VPS, shared with other production apps) | Anyone: floods at its address, scans; anyone who breaks into one container | The other apps; every service's data | SSH only over the VPN. Each Kuvo service in its own container: no capabilities, no new privileges, read-only root, capped CPU, memory and processes, no host port (`relay/docker-compose.yml`, `account/docker-compose.yml`). Account database backed up daily, age-encrypted, off the machine. |
| **Each computer's box** (Rust, `box/crates/`) | Someone with a join code or a pairing link; someone on the network path of an SSH add; someone who controls the update feed; a local process | Everything on that computer, and the setup | Join codes: 192-bit, only the hash kept, 15 minutes (`box/crates/kuvo_setup/src/installer.rs:64,175`). Pairing: a box answers only keys it paired (`box/crates/kuvo_peers/src/session.rs:293`). SSH add: Kuvo's own known_hosts, a changed key refused (`box/crates/kuvo_setup/src/ssh/transport.rs:148,206`). Updates: Ed25519 over the manifest with a pinned key (`box/crates/kuvo_keeper/src/manifest.rs:16,111-133`), every file by SHA-256 (`box/crates/kuvo_keeper/src/staging.rs:109`). The app's line: loopback only (`box/crates/kuvo_server/src/resident.rs:74`), a constant-time token (`box/crates/kuvo_server/src/local.rs:115-121`). |
| **Paid VMs** (#5065, being designed) | A customer: from inside their own VM | Other customers' VMs, the control service, the relay host | Nothing yet: see the gaps. |
| **Website and downloads** (`www.kuvo.run` on Vercel; downloads from GitHub Releases) | Someone who takes over the GitHub or Vercel account, or the domain | Everyone who installs | Account security of those three; the box's own updates are separately signed (above). |

## Gaps

| # | Gap | Severity | Fix | State |
| --- | --- | --- | --- | --- |
| 1 | Relay: a device whose reading the relay held back, waiting on what waits for it, was never expired, so one that never reads pinned up to 2 MB for good (64 per address) | High | Drop a line whose waiting bytes don't move for three checks | Done |
| 2 | Relay: memory waiting to go out was bounded per device only: a few addresses could fill the container | High | A 96 MB budget for everything waiting; the most backed up go first | Done |
| 3 | Relay: anyone could create setup leases without end, each a file kept for good, on a disk shared with other apps | High | 20 new setups per address an hour (computers on the relay's host aside), 100,000 in all | Done |
| 4 | Relay: anyone could register up to 200,000 push phones (~340 MB, rewritten whole every second) | High | 20 new phones per address an hour, 10,000 kept | Done |
| 5 | Relay: one IPv6 network counted as billions of addresses | Medium | Count IPv6 by /64 | Done |
| 6 | Relay: no cap on connections from everyone | Medium | 10,000 at once (about 15 KB each) | Done |
| 7 | Relay: a slow HTTP request was kept for 5 minutes; a save failing on a full disk crashed it | Low | 15 s requests, 10 s headers; a failed save is retried | Done |
| 8 | `porigam.com.tr` can't go behind Cloudflare, and while older apps use it the server's address stays public, so floods can skip Cloudflare | Medium | `link.kuvo.run` proxied; boxes point at it (below); the old name, rate-limited, until older apps are gone | Server steps written; box change not made |
| 9 | Turning Cloudflare on without taking the visitor's address from `CF-Connecting-IP` makes everyone look like a few Cloudflare addresses, and the relay's per-address limit would lock people out | High (if done wrong) | `real_ip` in the same change as the orange cloud | In the server steps |
| 10 | Cloudflare's bot checks can challenge Kuvo's own clients, which aren't browsers | Medium | Bot Fight Mode off, Browser Integrity Check off for the Kuvo hosts | In the server steps |
| 11 | Account: `/v1/admin` is on the internet behind one bearer key | Medium | Cloudflare Access (free, email one-time pin) in front of `/v1/admin` | In the server steps |
| 12 | Account README's restore copies the database in as root; the service (uid 1000) can't write it | Low | Restore through the container's own user | Fixed in README and server steps |
| 13 | Box: SSH add trusts a new host's key on first use (`accept-new`) | Low | Show the key's fingerprint to confirm on the first add | Next part (box doors) |
| 14 | Box: the app's line reads a whole body with no size cap (`box/crates/kuvo_server/src/local.rs:136`); needs the token | Low | A body cap | Next part |
| 15 | Updates: one pinned signing key for every computer | Medium | Key kept offline; a second key pinned now, so a rotation needs no trust jump | Next part |
| 16 | Paid VMs: nothing yet keeps one customer's VM from another's, the control service or the relay host; VMs egressing through the relay host's address would share one per-address limit and be exempt from the setup limit (`LEASE_RELAY_HOST_IPS`) | High (design) | Each VM in its own network with no route to the others or to the control service's private side; egress through addresses not on the lease exemption list; reach the relay and account service only by their public names | Next part (#5065) |
| 17 | Downloads: GitHub and Vercel accounts are the root of trust for a first install | Medium | Hardware-key 2FA on both, and on the domain registrar; signed or notarized installers on every system; checksums signed with the release key | Open |
| 18 | Relay: push kinds stay open for the retired phone app | Low | Retire them once no phone registers (the hourly log shows how many) | User's decision |
| 19 | nginx access logs keep visitors' addresses | Low | A short retention for the Kuvo hosts' logs | In the server steps |

## Moving the relay to `link.kuvo.run`

Both names reach the same relay process and data, so computers on either name keep reaching each
other. When the user says go, these point at the new name: the Rust box's default
(`box/crates/kuvo-box/src/serve.rs:65`), the move from the old Mac app
(`box/crates/kuvo_move/src/mac/preferences.rs:72`), the TypeScript box's default
(`box/src/link/mac/link.ts:103`), and each computer's saved relay URL, which join codes and pairing
links carry on to new computers. The old name stays served, rate-limited, until no released app uses
it.
