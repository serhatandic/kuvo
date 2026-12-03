# Integrations reach conversations through Kuvo

A Marketplace app is part of the setup, as in [Marketplace sign-in](marketplace-sign-in.md).
Its connection is local to each computer. A connected app is not a new MCP server in a coding
agent's config. It is a set of tools served by the computer's existing `kuvo-browser` MCP
server (the name remains for compatibility), reached through `kuvo-box mcp` or the
conversation's authenticated loopback HTTP connection.

## Contract

- Marketplace's private connected-app index (`box/marketplace/mcp-tools-v1.json`) contains only
  the local proxy addresses and their internal keys. No provider token, OAuth client secret or
  remote header is projected to agent config or environment. The resident's Marketplace
  connection service owns OAuth, refresh and requests to the provider; it rechecks the
  installation and local credential on every request. Open apps use this same path.
  A member withdraws the integration on deletion only after the main computer confirms
  the committed removal. A re-added integration cannot inherit the removed installation's
  credential, even if a computer missed the removal while away.
- On each `tools/list`, read that index afresh, select the apps available in the conversation's
  folder (including Marketplace bot scope), and collect their MCP tool descriptors. A failure
  in one app does not remove the rest. The names are `integration_<app-id>__<tool>` under the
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
  the engine's native session ID in request metadata; the resident resolves that ID in the
  running engine before applying folder scope. A call with an unresolved scope is refused.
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

The adapter stand-ins exercise the exact MCP connection each adapter supplies, including
the generic pair before any app is connected. They establish Kuvo's transport and the
fallback, not the behavior of a proprietary vendor's in-process tool cache.

| Agent | Previous delivery | Dynamic catalog evidence and fallback |
| --- | --- | --- |
| Claude Code | `mcp_set_servers` control message; server map in `claude/thread.rs` | [Claude MCP docs](https://code.claude.com/docs/en/mcp#dynamic-tool-updates) specify live list-change refresh for print/SDK mode; native notification, plus generic pair. |
| Codex | Thread config `mcp_servers.*` in `codex/thread.rs`; thread start/resume | [Upstream connection manager](https://github.com/openai/codex/blob/main/codex-rs/codex-mcp/src/connection_manager.rs) has conditional catalog refresh. No guarantee for every pinned version; generic pair. |
| OpenCode | Generated `config/opencode/opencode.json` and process config in `opencode/server.rs` | [MCP docs](https://opencode.ai/docs/mcp-servers/) specify direct tools and session metadata, not a guarantee for dynamic refresh in every version; generic pair, tested inside a stand-in model turn. |
| Cursor | `mcpServers` in SDK worker options (`cursor/thread.rs`) | [CLI MCP docs](https://cursor.com/docs/cli/overview) do not establish the SDK's cache behavior; generic pair. |
| Grok | ACP `session/new` or `session/load` MCP list (`acp/thread.rs`) | [Grok MCP docs](https://docs.grok.com/build/agents-window/mcp) describe restart for changed custom config, not list-change support; generic pair. |
| Antigravity | Same ACP path | [MCP docs](https://antigravity.google/docs/mcp#lazy-loading-default) describe on-connect schema caching; generic pair. |

The contract does not depend on an agent re-reading a config file, restarting its CLI,
or refreshing a thread. Notification-aware clients get the individual named tools; clients
with a fixed catalog can discover and call the same current tools through the stable pair.

This contract is for Kuvo's native tool server and the Marketplace's Streamable HTTP
MCP apps. A developer who replaces Kuvo's tool server with an explicitly configured
external program is replacing its tool surface, including this catalog. Local command
servers and older independently configured MCP servers continue through their own
existing transport; legacy SSE-only endpoints require their existing protocol adapter.
