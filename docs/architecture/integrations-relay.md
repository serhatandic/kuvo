# Integrations reach conversations through Kuvo

A Marketplace app is part of the setup, as in [Marketplace sign-in](marketplace-sign-in.md).
Its connection is local to each computer. A connected app is not a new MCP server in a coding
agent's config. It is a set of tools served by the computer's existing `kuvo` MCP
server (once named `kuvo-browser`), reached through `kuvo-box mcp` or the
conversation's authenticated loopback HTTP connection.

## Contract

- Marketplace's private connected-app index (`box/marketplace/mcp-tools-v1.json`) contains only
  the local proxy addresses and their internal keys; one turned off here has neither, only the words
  (`off`) for an agent that still asks for it. No provider token, OAuth client secret or
  remote header is projected to agent config or environment. The resident's Marketplace
  connection service owns OAuth, refresh and requests to the provider; it rechecks the
  installation and local credential on every request. Open apps use this same path.
  A member withdraws the integration on deletion only after the main computer confirms
  the committed removal. A re-added integration cannot inherit the removed installation's
  credential, even if a computer missed the removal while away.
- On each `tools/list`, read that index afresh, select the apps available in the conversation's
  folder (including Marketplace bot scope), and collect their MCP tool descriptors. A failure
  in one app does not remove the rest: it is asked again after 5 seconds, then after twice as
  long each time (30 minutes at most) while a conversation still has it, and only the
  conversations whose list went without it are told once it answers. The names are `integration_<app-id>__<tool>` under the
  existing MCP server name. Preserve the tool's description, input schema and result. Never
  expose the connection's internal key in a descriptor. Keep direct names within the common
  model tool-name constraints; all original names can be addressed via the generic tools.
- `integration_list` (optional app id) discovers the current app ids and exact tool names and
  argument schemas. `integration_call` takes an app id, tool name and argument object.
  These two stable tools are available even before any integration is signed in. Agents that
  retain an earlier catalog use them on their next model step, not a process restart. An
  already-cached named tool is rejected once its app is removed, signed out or outside scope.
- Each conversation has its own upstream MCP session for an integration, and each request is
  addressed to that same computer's proxy. Requests with side effects are never automatically
  replayed. When the upstream session is no longer valid, a later call can reconnect; the
  failed call is reported rather than silently repeated. This aggregates MCP tools, not
  resources, prompts or server-initiated elicitation.
- Initialize advertises `capabilities.tools.listChanged: true`. The authenticated GET on
  `/mcp` is an SSE stream; the stdio forwarder subscribes after initialization and writes
  `notifications/tools/list_changed` to the agent. A new subscription gets a catch-up
  notification. An atomic change to the connected-app index (add, sign in, sign out, remove,
  rejected credential) invalidates the catalog and notifies the connected clients.
- An OpenCode shared MCP connection can list before a conversation is known. Its calls carry
  OpenCode's native session ID in request metadata; the resident resolves that ID in the
  running OpenCode before applying folder scope. A call with an unresolved scope is refused.
  Other agents use their authenticated conversation key and its owning folder. Blocks on the
  original Marketplace server or tool name still apply, including calls through the generic tool.
- Marketplace's former settings projection is retired only if the entry matches the recorded
  value it wrote (including OpenCode's resolved file references). Unrelated settings servers,
  independently edited entries and agents' own configuration are not taken over.
  Once a shared OAuth integration is signed in on a computer, the computer also retires
  its enabled old settings OAuth entries for the same normalized endpoint with no
  usable separate grant, custom headers or separately configured OAuth client, using
  compare-and-set on the old entry. An exact OpenCode projection of that entry is retired
  too. A usable separate grant, uncertain credential status, independently edited native
  entry or unrelated endpoint is left alone for explicit duplicate resolution. Until the shared sign-in exists, the older
  local entry is kept. The normal per-server relay is still used for computer/project MCPs outside Marketplace.
  An agent already connected to an old version's per-app MCP server can retain its old
  catalog until it refreshes or resumes; new sessions receive only the shared server.

## Agents

No agent is promised to refresh its tool list live: Claude Code does for print/SDK mode (it
honours list-change notices); Codex only conditionally; OpenCode, Grok Build and Antigravity
cache their catalog (Antigravity restarts or caches on connect). So every agent gets the
generic pair too. The adapter stand-ins exercise the exact MCP connection each adapter supplies,
including the generic pair before any app is connected; they prove Kuvo's transport and the
fallback, not a vendor's in-process cache.

The contract does not depend on an agent re-reading a config file, restarting its CLI,
or refreshing a thread. Notification-aware clients get the individual named tools; clients
with a fixed catalog can discover and call the same current tools through the stable pair.

## Kuvo's own tools, the same way

Each tool listed is sent with every step of an agent that doesn't defer definitions (all but
Claude Code), so `tools/list` holds only what agents call in many conversations
(`own_tools::LISTED`, and `LISTED_BOT` for a bot) and the pair `find_tools` (a name or words:
the matching definitions; nothing: every name) and `call_tool` (a name and its arguments). A call
through `call_tool` is the tool's own call: the same checks and answer, and its step is saved
as that tool with its arguments. The native tool server checks the conversation's live policy
for that inner tool before dispatching (the Work Queue's route already does this). This is
independent of whether the agent's approval request includes arguments, including on Codex.
Only the inner tool can be approved and remembered; the conversation's Blocks and native
child role rules still apply. A stopped or unverified call cannot run. Every agent gets the same, but for a bot on OpenCode: its one
connection for every conversation lists only the bots' own tools of a bot's list (as before,
each conversation that isn't a bot's leaves them out; a box gone back to an older release knows
only those), so such a bot reaches start_session, show_file, answer_ask and cancel_wake_up
through `call_tool`. A found tool isn't
added to the list by `list_changed`: OpenCode, Grok Build and Antigravity keep the list they got,
and for the others a changed list would change the start of every later request and its
cached prompt. The server's notes say how to reach a tool they name that isn't listed.

This contract is for Kuvo's native tool server and the Marketplace's Streamable HTTP
MCP apps. A developer who replaces Kuvo's tool server with an explicitly configured
external program is replacing its tool surface, including this catalog. Local command
servers and older independently configured MCP servers continue through their own
existing transport; legacy SSE-only endpoints require their existing protocol adapter.

## API keys for custom HTTPS services

In Add Integration, paste an API key or choose the named Vault suggestion for the exact host.
The default sends `Authorization: Bearer <key>`. For a service that expects `X-API-Key`, set
the header name in Advanced and turn off Bearer token. Existing integrations can still use
`Bearer {env:NAME}` in Authorization. That reads NAME on each computer running the integration.

Only add services you trust. The service receives the key during the connection check and
on each request. Kuvo checks initialize and tools/list before saving a new key. The Vault
keeps the value and distributes encrypted copies according to the item's location settings.
A key that bots can read in commands needs a fresh replacement. Linked keys stay unavailable
to commands even after removal of the integration. You can still reveal the key in the
unlocked Vault on a computer that keeps a copy.
Removing the integration on one computer keeps its approval. Add on This Computer
restores access using that computer's current copy.

The setup's installation names the Vault item. Approval on the item covers the installation
ID, service ID, exact endpoint, header name, formatting and other headers. A computer waits
for its current Vault copy before publishing the local proxy. The proxy reads that copy again
on use, refuses redirects and checks response headers and streamed bytes for a literal echo.
A service can deliberately encode or transform the key, so these checks cannot make an
untrusted service safe.
