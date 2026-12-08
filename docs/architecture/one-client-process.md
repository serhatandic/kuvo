# One client process per computer

See [Small computers](small-computer.md) for the resource budget.

Each enabled computer has one resident box server for local HTTP, SSH and paired
relay clients. The keeper or Kuvo Helper starts it. The resident also owns box services, including usage, Insights, artifacts, Library, voice and Work Queue sign-in. OpenCode and the browser run on demand. The agent holders retain their independent lifetimes.

| Entry | Current owner and contract |
| --- | --- |
| Local HTTP | `serve --resident` publishes the password-protected loopback address in `run/serve.json` after HTTP and SSH are ready. |
| Relay | Resident owns paired client sessions and peer mail, the lease, setup saves and following, fleet progress, vault and upkeep. The relay service is in `relay/`. Peer mail and paired sessions use distinct protocols. |
| SSH | Both keeper verbs pass requests to resident over an owner-only socket. `route-to` authenticates the addressed box and pairing with Noise and streams response bytes. `route` keeps OS-account authority, the header allowlist and one-answer framing. |
| Service endpoints | The resident owns the service endpoints. SQLite and history scans run off the request loop. |
| Private workers | OpenCode, session holders and browser processes keep independent interfaces. Kuvo Helper serves Mac secrets and permissions. |

See `box/crates/kuvo_server`, `box/crates/kuvo-box/src/serve.rs`,
`box/crates/kuvo_keeper` and `mac/helper/Sources/KuvoHelperKit/BoxHelper.swift`.

`box/crates/kuvo_protocol/schema` is the route inventory across HTTP, relay and SSH. The relay lease in `box/crates/kuvo_setup/src/lease.rs` selects the main, the main commits setup saves alone, and members follow verified state. Moves need only source and destination.

Keep these entry differences when sharing dispatch:

- Local HTTP verifies its password and distinguishes the nearby app and attached desktop. Relay and addressed SSH derive identity from pairing, with pairing checks and revocation at their boundaries. Keep legacy SSH authority and the holder's proven, allowlisted operations separate.
- Keep 0.7 compatibility through the Mac front for machines, hosts, asks, Mac settings and engine routes. Preserve its callback, fallback and retired-path rules for installed older clients. The machine adapters and own-home Mac box also answer their existing variants.
- Local HTTP upgrades the browser view. Relay supports that view and its allowlisted engine sockets. SSH has response streaming. Preserve each adapter's paths, limits, response framing and cancellation. Preserve the current notice hold and pairing-change behavior per entry during the refactor.

## Rules

1. Keep `serve` and the private `run/serve.json` discovery contract. Current desktops recognize the command as well as the record.
2. Serve with zero paired clients while enabled. Start outgoing relay and optional work on demand.
3. Keep both SSH verbs and their wire contracts. They pipe to the resident server over a private socket, which verifies the addressed identity and pairing and keeps the alias's existing authority.
4. A release switch must preserve active work and accepted operations. A short reconnect is allowed; existing feeds and receipts recover.
5. Keep old CLI, records, routes and feature contracts while a supported release still needs them; retire split ownership only after that.

## Launch and rollback

The release selected by `bin` determines the launch. The keeper and Helper
start resident for a release that advertises it. Resident locks its home, writes
a generation to `serve.json` and projects its PID in `link.pid` for older
readers. The readiness judge checks live `kuvo/info` against the selected build
and generation. The private SSH selection persists across restart, preventing an
interrupted request from falling through to one-shot dispatch.

A rollback to an older release restores split `run` and `serve --kept` on
machines (including machine-kind Macs) or legacy Helper `serve` on an own-home
Mac. The older demand markers and both SSH wire contracts remain readable.
Older clients can still use the SSH route; the current app uses the paired relay for other computers.
