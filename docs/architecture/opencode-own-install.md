# OpenCode: the computer's own installation

Built in December 2026; what follows is the plan it was built from. Extends [OpenCode as one more coding agent](opencode-agent.md).
Today `kuvo_store::home::opencode_executable` picks the newest release in
`~/.kuvo-code/engine/` (2.2.6 is the install floor, not a ceiling; lokum has 2.4.4).
Kuvo's private XDG folders also separate its sign-ins from the terminal's.

## 1. What needs OpenCode?

| Rust box use | Requirement |
|---|---|
| Conversations, bots and wake-ups | Minimum + v2 HTTP/event contract (prompts, receipts, steering, asks, compact, history, moves); bots use the same adapter. |
| Catalog and sign-in (`kuvo_engine::models`, `provider_keys`) | Minimum + catalog/credential API; keep the cached picker. |
| Titles (`opencode/titles.rs`) | Minimum + rename events/session read; retain existing titles. |
| Usage/limits (`kuvo_services::usage`) | Supported read-only DB schema and step events; no launch or fixed binary. Unknown schema means unavailable, not zero. |
| Server (`opencode/server.rs`) | Minimum + authenticated loopback HTTP/SSE; keep the on-demand, adopted-on-restart server. |

No fixed version is needed. Start at **2.2.6**, the conservative tested minimum; prove
the contract on it and 2.4.4. Check candidates' capabilities, not just their version or
`GET /api/session`; cache bounded checks by executable identity and report incompatibility
through agent status. No hidden fallback for new work. Other agents need no OpenCode.

## 2. Same program, same sign-ins

Use the other agents' login-shell PATH discovery and `kuvo_agents::program_updates`:
[official v2 installer](https://opencode.ai/docs/) on Mac/Linux/WSL, maker's standalone
binary in a user PATH directory on native Windows; no admin rights. Recheck
`opencode --version` in a fresh login shell. Update via the owning installer (native,
Homebrew, npm), existing Update All, auto-update setting and notices. Lease the program
in `run/agents/programs/opencode/v_…`; terminal or Kuvo updates take effect after active
server work finishes. Fresh Kuvo installs need not install OpenCode until requested.

Use native data/config paths, respecting XDG and DB overrides
([CLI paths](https://opencode.ai/docs/cli/#paths)). One credential store: Add Key and
Disconnect in either place affect both. Retire temporary external-key import/suppression;
refresh the catalog on credential change. Keep Kuvo's tools, permissions, skills and temp
files as launch overlays, not writes to global settings. Never stop or adopt a terminal
server. Prove shared DB visibility and safe concurrent OAuth refresh with the native
service; if private-server sharing is unsupported, require equivalent per-session
permission/tool isolation on the native shared server before cutover. No second live
credential store. All logic stays in the box; no new client routes.

### Cutover (slice 3)

The ordinary agent installation and leased executable now serve conversations,
model lists and account operations. The same program updater and lease rules apply
as for other agents; no OpenCode-only version hold. An isolated authenticated
HTTP, OpenAPI and SSE capability probe is cached per executable identity before
that executable can open native data. The private runtime is no longer selected
for new work. A running server from an earlier resident can still be adopted until
it is quiet; a migration service reads a private consistent backup and imports
through OpenCode's own authenticated HTTP API. The original private database is
retained. Credentials with an unverifiable provider, method or endpoint remain
in the protected source and produce a reconnect notice; they are not silently
activated in the terminal's account. Native history readers use the verified database path and the legacy
session IDs in the local migration journal; new Kuvo sessions have their normal
agent records. The terminal's unrelated sessions are not added to Kuvo's
conversation list. The journal contains paths and IDs, not credentials, and
is committed only after verification. A blocked migration keeps its source and
reports failure rather than silently starting a second live store.

Concurrent refresh uses OpenCode's own lock: the archived 2.2.6 implementation
takes `credential-refresh:<id>` via `Credential.lock`, reads the current
credential inside that lock, checks if it is still expiring, and refreshes it
only then. 2.4.4 uses the same cross-process lock and re-read, with an additional
changed-while-refreshing check. Both put these locks in the native
`XDG_STATE_HOME/opencode/locks` directory. Native launches now share that
state root as well as the data and config roots; cache and temp remain contained.
This is upstream implementation evidence, not a test renewing a real OAuth token.
The credential rehearsal uses synthetic key and OAuth records only.

Native configuration stays untouched. Old provider/plugin definitions must match
the terminal's definitions before the old launch overlay is used; a mismatched
remote MCP cannot receive a native OAuth grant or headers. Kuvo's own relayed
MCP servers use its relay credentials with native OAuth disabled.

The legacy raw API is scoped to recorded Kuvo session identities and cannot read
raw credentials or delete shared DB rows. Removing a Kuvo conversation removes
its ownership receipt and its Kuvo record; OpenCode retains the native row,
because its recursive delete has no atomic cross-process ownership guard. Native
Insights reads only owned conversation records, not terminal titles or lineage.
Usage limits still follow the provider's own account information.

Backups materialize a portable database of explicitly owned rows from a read-only
native connection. Credentials, terminal rows, unrelated children and tombstones
are excluded. Restoring on a fresh replacement stages that scoped database for
migration; recovery on an already-cutover computer holds the archive for review
rather than overwriting its live native database. The private source and pinned
release remain for historical recovery and the final distribution retirement
slice. An unsupported standalone blob or an unverified history import refuses
cutover and keeps the protected source, rather than losing its files.

The historical preparation and pre-cutover evidence from slices 1 and 2 follow.

### Historical transitional maintenance (slice 1)

`kuvo_agents::program_updates::COMPUTER_OPENCODE_MAINTENANCE` enables the
computer's PATH program in Accounts and maintenance. It does not select the
conversation program: `kuvo_engine::launch::agent_program` and the OpenCode server
still resolve the private release and its existing data paths. The existing private
installer still provisions that release when an installation is requested or when
a PATH installation is first discovered without a private copy. Terminal updates
stage compatible binaries using the common program store; they do not restart or
change the private conversation server. The minimum-version and CLI capability
checks run without a server; the full authenticated HTTP/event contract check and
native-store isolation are required in slice 2 before cutover.

### Historical transitional sign-ins (slice 2)

The native sign-in service is prepared behind the same switch, but **not wired to
Accounts or model selection yet**. A key added in Accounts must remain usable
by conversations; until the migration can move both together, those routes
keep their existing private-runtime behavior. `kuvo_engine::native_sign_in_environment`
restores the user's native data and config roots (including saved XDG values and
the database override), retains contained cache/state/temp paths and discards the
old Kuvo launch overlay. `kuvo_agents::opencode::NativeSignIns` uses a leased
checked executable, a separate authenticated loopback process, no Kuvo tools,
no session routes, no global settings projection and no terminal-server adoption.
Its own separate process record permits verified cleanup of an interrupted sign-in
process on the next start; an unverified live process is not stopped. An
exclusive per-home service lock prevents two instances replacing one another.
It opens credentials only through OpenCode's own API. Credential values in API
responses are removed before returning metadata; both stores can be read
separately for migration without copying or changing either.

Pre-cutover scenarios:

- `opencode_shared_store` (Rust box integration test) uses two real archived
  releases, fake keys and a local catalogue, and tests cross-process credential
  reads, writes and disconnects, concurrent writes, database integrity and
  preservation of the private store. The native API owns all writes. Both
  same-version and mixed-version pairs are exercised.
- `agents-opencode-shared-store` (conformance) starts two servers on one native
  DB and config, one with Kuvo's permission overlay. The terminal runs a local
  scripted tool without an ask; the other server asks, waits and executes only
  after approval. Both get their HTTP and SSE conversation events and the native
  config remains unchanged. Both actual 2.2.6 and 2.4.4 pass this scenario.

The direct credential API accepted concurrent writes on both releases in the
isolated proof, including two different credentials for one provider on 2.4.4.
On 2.2.6 either this API or the higher-level `connect/key` operation can explicitly
reject a contended request with HTTP 500 (2.4.4 accepted both in the probe);
do not treat that response as success or blindly retry an ambiguous mutation.
Safe concurrent OAuth token **renewal**, rather than storing fake credentials,
still needs upstream evidence before switching on native conversation sign-ins.
Slice 3 must also gate the supported API at executable selection and use the
native credential change signal or fresh list reads across processes, not assume
the local server's event stream observes terminal changes.
Before migration, validate the private server's actual database location: old
launches can also inherit an absolute `OPENCODE_DB` override. A private/native
store that already resolves to the same file must never be imported into itself.
The cutover must also supply the actual native login environment to the prepared
path resolver; shell-only XDG or database overrides cannot be inferred from PATH.
Prove executable lease/recovery through a resident crash and update before the
service is activated; no sign-in attempts are currently carried across a restart.

Use the maker's archived platform packages for both versions; on Mac ARM64
these are `@opencode/cli-darwin-arm64@2.2.6` and
`@opencode/cli-darwin-arm64@2.4.4`. Set `KUVO_TEST_OPENCODE_226` and
`KUVO_TEST_OPENCODE_244` to the executable paths for the Rust test, or
`KUVO_CONFORMANCE_OPENCODE` and `KUVO_CONFORMANCE_OPENCODE_NEWEST` for the
shared-store conformance area. Neither scenario requires a provider account.

The new credential and shared-database permission scenarios pass on both
releases (including all four same/mixed-version combinations for credentials).
The existing provider lifecycle, rewind, and bot scenarios also pass on both;
the seven targeted usage/Go scenarios pass with fixture credentials. The real
OpenCode Go turn is deliberately not run with a real credential.

The broader conversation contract is **not yet fully proven**: the existing
OpenCode conformance areas gave 53 pass / 3 fail / 1 skipped on 2.2.6 and
43 pass / 13 fail / 1 skipped on 2.4.4. Both encounter the older-server
record disappearing after the last turn, and message/letter steering at a
turn boundary. 2.4.4 additionally differs in history search, provider naming
and model availability, project model discovery, custom subagent projection,
compaction and child-session behavior. These paths still use the private
runtime; none calls the new sign-in service. They must be settled before the
conversation cutover, rather than widening the supported range based only
on the credential proof.

The exact slice-1 merge was also rebuilt and the affected scenario areas
rerun. On 2.2.6, 26/30 passed: all three slice-2 failures reproduced, plus one
compaction timeout. On 2.4.4, 31/44 passed and all thirteen failures reproduced.
No failing scenario was unique to slice 2. Keep these compatibility gaps a
cutover gate; a fixture's provider label or removed model ID may be a
legitimate upstream change, but search, project settings and turn behavior
must be proved through the real adapter.

## 3. Move existing setups automatically

After the keeper accepts the new release, prepare/check the PATH install; if missing,
install officially for existing OpenCode users only. Update incompatible installs through
normal maintenance; failures report and retry without losing existing work. Adopt the old
server until turns, asks and admitted inputs settle; queue new OpenCode starts briefly
during migration, without blocking other agents or computers.

Take a consistent private DB backup. Use OpenCode's [export/import API](https://opencode.ai/docs/api)
to merge sessions into the native DB (parents first); verify IDs, messages, attachments
and continuation. Never overwrite a terminal DB. Keep Kuvo IDs, worktrees, receipts,
bot/wake links. Point history, inventory, models and usage at the native store; scope
Kuvo's backup/move/restore to Kuvo-owned IDs, not unrelated terminal history.

Import missing credentials locally through the native API, only for matching provider
and endpoint identity. Keep the terminal's active credential; preserve distinct compatible
keys as inactive where supported. Respect Disconnect. Transfer OAuth only after the old
renewal owner stops. Never print/log secrets, pass them as command arguments or send them
to peers. Unverifiable mappings/import failures retain the protected original and use
existing sign-in notices. Verify by IDs/status, not values. Mark migration complete only
after verification; retry by ID without duplicates. Retain the old source for rollback,
not live sign-ins. Trial rollback uses the unchanged source; subsequent rollback targets
must understand the new location. Never revert to stale credentials or history after new work.

## 4. Remove the private distribution

Yes, after adopted processes, legacy readers and rollback paths no longer need it.
The TypeScript removal relocated the old engine pin to `box/resources/shared/engine-pin.json`; don't duplicate
that work. Retire the pin, managed release selection/download, `engine/<version>` and
signed engine fields once old-reader/bridge fixtures permit; keep immutable historical
packs for old upgrades, and only a Rust compatibility minimum for new installs.
Fresh installs have no `engine/`. Unlink/wipe removes Kuvo's leases and data, never
the user's program, credentials or terminal history (the existing agent footprint exception).

## 5. Build slices and tests (estimates)

1. **S — 4–6 h:** discovery/install/update; `agents-updates`, `agents-opencode-updates`:
   absent/PATH-only, old/incompatible, official install, external update, notices, active lease.
2. **M — 1 day:** shared store and contract; `agents-opencode-{models,providers,live,rewind}`,
   usage/Go, bot scenarios: sign-in/disconnect both ways, concurrency, tool/permission
   isolation, no leaked secrets; real 2.2.6/2.4.4 and incompatible stand-in.
3. **L — 1–2 days:** cutover; history, keeper, move/backup scenarios: private-only and
   pre-existing native DB, conflicting keys, running turn/ask, queued receipt, resume,
   interrupted/repeated import, rollback.
4. **M — 1 day:** retirement; fresh install and upgrades from released 0.7.2 / early
   0.8 beta (signed bridge) and previous Rust, skipped release, mixed computers, wipe,
   five-target release dry run without private distribution.

Use isolated homes, fixture keys, archived releases (not rebuilt TypeScript), targeted
scenarios through real components on Mac, Linux, WSL and Windows. Prove each new
scenario fails before the change.
