# OpenCode as one more coding agent

OpenCode is a coding agent next to Claude Code, Codex, Grok Build and Antigravity, not an engine the
box is built around. This page says how the box ([rust-box.md](rust-box.md)) runs it and what a change must keep true.

**Rule: nothing starts OpenCode unless an OpenCode conversation or an OpenCode sign-in needs it.**
Opening the app, a model picker, usage or agent-update progress never starts it. In Settings only
Accounts lists OpenCode's providers; a page that just names the coding agents reads those alone
(`model_settings::coding_agents`). A model picker
never starts a coding agent just to list models: Codex and OpenCode answer from their kept list or
cache unless one already runs, and Kuvo never deletes Codex's own model cache.

## 1. How the box runs it: its own server, one process per computer

The box runs `opencode serve` from the computer's own OpenCode install on a private loopback port
with a random password, and talks to it over HTTP and its event stream (`kuvo_agents::opencode`).
ACP was rejected: `opencode acp` starts that same server as a child, so ACP meant two processes and
about three times the memory idle. The server also steers natively: a message sent during a tool
reaches OpenCode at its next step, and the tool and the turn go on. It is also where OpenCode's
models and sign-ins are read.

- **One server per computer.** It carries every OpenCode conversation, sign-in and model list. It
  starts for an OpenCode conversation, an explicit provider discovery or sign-in, or an older
  client's explicit OpenCode request. Live observations (including open event streams) never renew
  its idle deadline; if it parks during a catalogue read, its kept list stands in. A quiet OpenCode
  conversation releases its hold after three minutes, then the server parks after the shared
  five-second release grace. Active turns and their operations keep their holds
  (`opencode/server.rs`, `session_runs.rs`).
- **A second one while a project is held.** Conversations in a project whose own files would start
  programs run on a server of their own until the person has said yes to those
  (`project-starts.md`). It lives as this one does, with the same database.
- **A resident restart.** Before posting a prompt the resident saves its native ID, conversation
  and server. If that server survived, the next resident follows the same turn, replaying from
  that ID and checking the inbox when delivery is still uncertain. It follows the native cursor back to the prompt.
  If the server died too, the queue checks the native receipts as for any interrupted handoff.
  If only the end is available, it keeps the saved beginning and marks the missing output.
  A note alone never authorizes a new POST. On an uninterrupted feed, once every input
  reached the turn, the listener can confirm a saved final answer from the matching
  step's stop, execution success and an idle session. Startup, reconnects, gaps,
  children and uncertain ends need the transcript. A request has eight seconds.
  Saving the rows and finishing a child have no such deadline. Each text block keeps
  its byte count for this turn so an overlapping read adds only the missing words.
  The listener checks activity and the parent of the latest answer before finishing.
  An incomplete read is retried at increasing intervals up to 15 seconds. Three minutes
  without a result or evidence of work ends the wait with an unknown outcome. A
  complete read showing an admitted input still unconfirmed says that instead. Activity
  in the parent or any of its children resets that clock.
- **Its settings, however long** (`opencode/told.rs`). OpenCode takes settings that stand over a
  person's own (`OPENCODE_CONFIG` too) and a project's in one environment variable,
  `OPENCODE_CONFIG_CONTENT`, and in no other way. Linux allows 131,072 bytes for it, Windows 32,767
  characters. So what grows without end isn't in it. OpenCode goes by the last rule that fits: what's
  never allowed is told last, and what's allowed of the things it always asks about isn't told, as it
  could let through what another rule never allows. Where the rest are still too many, those the box
  answers by anyway are left to it. A subagent's instructions and description are files the settings
  name (`{file:…}`), in `run/agents/opencode/texts`, for this account alone. OpenCode reads them again
  for every folder it opens, so they go when its server has ended, or at the next look where a crash
  left them.
- **What never holds, and what a project may not allow** (`opencode/withheld.rs`). An agent's own
  rules count after Kuvo's, and a project can give them (`agents.build.permissions`, a subagent of
  its own). What was once always allowed is OpenCode's to remember for the whole project. So Kuvo's
  plugin looks at each thing OpenCode is about to do. It refuses what the conversation never allows,
  by its rules as they are now, for its subagents too. It has you asked about what a project let
  through. Whatever else is allowed of a kind some of which is never allowed goes to the box alone,
  which knows all a command runs: it refuses what's never allowed and lets the rest go on, and nothing
  is shown of it. Only a command Kuvo can't read whole is asked of you. Where the plugin couldn't run,
  the log says so, and OpenCode's own reading of the rules is all that holds.
- **The folders it has open.** OpenCode opens a project for each folder it's asked something in: about
  13 MB, and a process for each tool server, Kuvo's own (`kuvo-box mcp`) too. Kuvo has it let go of
  one after five minutes in which nothing happens (`experimental.location_idle_timeout`, an hour by
  default), unless your settings for every project say how long. OpenCode keeps a folder where a turn, a subagent, a command or an approval is under way,
  and opens one again with its next message. So Kuvo opens none only to read: models are asked for
  in a folder only where other OpenCode settings hold than in its own folder, or with GitLab, which
  lists by project (`kuvo_engine/src/models/place.rs`),
  and every one-off answer, of any agent, runs in one empty folder (`kuvo_agents/src/generate.rs`).
- **A conversation is one of its sessions** with the conversation's own ID, so Kuvo's tools (one
  of its MCP servers, from the tools relay) know which conversation called them.
- **Kuvo's instructions** go in its session's instructions entry, not in the prompt.
- **Compatibility:** the adapter speaks OpenCode's v2 HTTP API and SSE events, and checks that the
  server answers `GET /api/session` before use. The minimum version and command checks live in
  `kuvo_agents/src/program_updates/opencode.rs`. The
  signed engine fields and old CLI self-test form stay only for returning to older boxes.

What the adapter maps from the server:

| Behaviour | On its server |
|---|---|
| Permission asks | `permission.asked`, answered `once`, `always` or `reject`; a subagent's asks are its parent's |
| Your own rules | It asks before changes, commands and web pages anyway. With a rule on reading, searching the web, subagents or skills, its session is set to ask before those too, and the box answers by the rule. OpenCode itself is told only what's never allowed and what else to ask about, never what's allowed (see below). What's never allowed is in the session's own rules too, which count after everyone's and which its subagents have as well |
| Question asks | `form.created`, shown as the app's card; answered, or withdrawn with your words |
| Child sessions | `session.created` with `parentID`; the subagent's step names it, and it's a conversation of its own |
| `/compact` | `POST …/compact`; `session.compaction.*` |
| Usage and cost | Each step's tokens and cost (`session.step.ended`) |
| Model variants | `POST …/model` with its `variant` |
| Stop | `POST …/interrupt`; the turn ends `interrupted` |
| Steering | Native (`delivery: "steer"`), heard at its next step |
| Modes | Sessions run as `build`; one left in `plan` goes back to building |
| Sign-in | Its own integration routes on the same server, started for a sign-in |

**Send Now.** Native Send Now first saves the session and input IDs with Kuvo's waiting message.
`POST …/prompt` returns a durable input receipt. If the response is lost, Kuvo checks
`GET …/inbox` and then `GET …/message/<id>`, in that order: a durably admitted input can move
between them. Only an exact native user input confirms delivery. An absent ID, an ambiguous
conflict or an unreadable response does not prove refusal, so it stays unconfirmed for Resend and
is never sent again automatically. `agents-opencode-rewind.test.mjs` cuts the handoff before the
reply with the input in the inbox, in history, or absent.

A turn's first message is different after a restart: no request of Kuvo's is on its way any more, so
one that's absent goes again under the same ID. If the first comes after all, OpenCode still takes
the ID only once.

**Turns OpenCode starts on its own.** When a background command finishes after its parent turn,
OpenCode can deliver a synthetic inbox item with `source: shell`. The watcher in
`opencode/own_runs.rs` waits for the first step of a new execution before offering it to the
resident, even if the conversation has been parked. It ignores duplicate reports and runs that
already belong to a prompt. If the resident refuses the turn after Stop or during Undo, the
watcher interrupts it. The watcher can miss a run that begins during a gap in the event feed or a
resident restart; the next turn then waits behind that run. See `agents-opencode-own-turns.test.mjs`.

A shell command it left running also keeps the conversation and its server alive. When it ends, Kuvo
ends it in the conversation's background work, and OpenCode's own state decides who goes on
(`let_go` in `opencode/shells.rs`). Nothing more is started once a turn here heard OpenCode take the
command's report. While the session is in `api/session/active` with the report still to take, in a
run a turn here will hear, Kuvo waits, however long the first step takes. When the session is idle,
or runs something no turn here follows, for 5 seconds, Kuvo starts one turn with the command's exit
status and last lines of output. When the state can't be read, Kuvo starts nothing for a minute and
then starts that one turn: OpenCode runs one turn of a session at a time, so it joins or follows
whatever began meanwhile. When the server is gone, nothing can run there, and Kuvo starts the turn.
A conversation you stopped starts none.

**Asks.** OpenCode asks before a command and waits with no time limit, so an ask that's lost holds
the session for good. A turn answers what its session and its subagents ask, also what the run
before it asks while the turn's message waits behind it; that run's steps and its end stay out of
the turn. Besides hearing the events, the turn reads OpenCode's open asks again after a gap in the
feed, and once a minute while it waits for its message to be taken or while a command it called has
no shell yet. `opencode/asks.rs` keeps which asks are held or answered for the whole conversation,
so each shows one card and gets one answer, sent again until OpenCode has it or says the ask is
gone. A decision that fails refuses the ask and tells the agent why; only a resident that's going
away leaves it, for the next one. A command that has no shell though nothing is asked about it was
never started, and after 10 minutes the session is reported as stuck.

`agents-opencode.test.mjs` checks next-step steering on
the computer's OpenCode server, including a tool finishing while a turn is still running.
The captured beta inventory and paused queue are checked through today's session list and
queue routes by `engine-golden.test.mjs`, without starting OpenCode. Raw engine session paging
is no longer the app's list interface; project paging is covered in `engine-sessions.test.mjs`.

## 2. The app's `api/…` routes

The app picks a conversation's prefix from the box's answer to `kuvo/sessions/:id/location`, and a
background command's prefix from its `agents` flag. The app never calls `kuvo/engine/*`.

- Session reads, message pages, model changes, the event stream and shell output go to the agents
  surface (`kuvo/agents/api/…`).
- Terminals (`api/pty…`) and the sign-in routes (`api/integration…`) keep their `api/` paths and are
  box-owned. The sign-in paths are handled by the OpenCode adapter and start it. OpenCode's
  provider IDs (`anthropic`, `openai`…) can't move under `kuvo/agents/api/integration/:p`, whose
  IDs are agents (`claude-code`, `codex-cli`). `GET api/integration` answers from the cache and is
  only for boxes from before `kuvo/accounts/catalog`.
- Compact and shell commands go through box-owned `kuvo/sessions/:id/…` routes.
- Anything else under `api/…` is a passthrough kept only for released Macs, behind a compat marker,
  until none connect.

## 3. What stays outside the agent

- **Terminals.** The box has its own PTY: `kuvo_os::pty`, with `openpty` on Unix and ConPTY on
  Windows. `kuvo_services` serves `api/pty`.
- **Sign-in and models.** API keys, OAuth providers and OpenCode Go are OpenCode's accounts,
  handled by its adapter. Accounts asks the local OpenCode server for its providers. Disconnect
  removes a provider’s credentials through that server and checks the result. OpenCode imports
  its older `auth.json` only once, so Disconnect also removes that provider’s saved sign-in
  from the native file. It leaves the private migration source alone, until that goes
  (`opencode/old_store.rs`): once the move is a day old, no update is on trial and no old program
  runs, the old database and the move's two copies are compared with the native one, conversation by
  conversation and message by message, and removed. What the native one lacks (a conversation that
  differs, saved permissions, sign-ins the move left behind) is first written to one small private
  file, `data/opencode-migration/kept.db`, and read back. Nothing reads that file. The native
  database is only ever read there. The model
  list stays `kuvo/models/offered`, merged from each agent's catalog (`AgentModelSource`,
  `kuvo_engine/src/agent_models.rs`). OpenCode's catalog is a cache the adapter writes whenever
  OpenCode runs, from `session/new`'s model choices and after a sign-in. On a computer where it
  never ran, the picker shows OpenCode as an agent to set up, like any other.
- **MCP servers for other agents.** The box reads `box/opencode.json` and each project's own file
  itself, instead of asking OpenCode (`kuvo_agents/src/tool_relay/settings_servers.rs`), so no agent's turn starts OpenCode.
  OAuth for a remote MCP server is the box's own (`kuvo_agents::mcp_oauth`): discovery, client
  registration, PKCE, the code exchange and refresh, with the tokens in `keys/mcp-oauth.json`
  (0600, behind a store interface the vault can take over). The tools relay adds them to every
  agent's calls, OpenCode's too. The sign-ins OpenCode made earlier are taken from Kuvo's old
  database of it as the first is needed after a start, and once more before that database goes. A client set up in the settings
  file returns to OpenCode's address (`127.0.0.1:19876/mcp/oauth/callback`), which such clients
  were registered with.
- **Bun.** Grok Build downloads its own small pinned Bun on first set-up or use (SHA-256 checked,
  side by side under `run/agents/programs/bun/v_<version>/` with file leases). Nothing downloads
  or starts until Grok Build is set up or used. Rust npm tools use the same contained Bun when system
  Node/npm is unavailable.
- **OpenCode's program** comes from the login shell's PATH. The server and Accounts share
  the same selection. On an ordinary computer the original installer handles updates. Adding
  a computer installs OpenCode only when its provider sign-ins were selected for copying.
  The server runs a checked copy under `run/agents/programs/opencode` so an update leaves
  running work alone. Old private engine folders stay available for rollback.
- **Rented computers** can inherit a system program that their unprivileged account cannot
  replace. After admission the background program check provisions missing or too-old OpenCode.
  The first server start can also request the same install. Kuvo downloads the native npm
  package, checks its integrity, version and commands, then renames it into
  `~/.kuvo-code/tools/opencode/`. Kuvo prefers this copy to the system program and updates
  it the same way. Later optional updates follow the ordinary automatic-update setting.
- **Usage and limits** stay in `kuvo_services`. OpenCode's usage and OpenCode Go limits are read
  from its database without starting it (`box/crates/kuvo_services/src/usage`).

## 4. OpenCode conversations

- **Listed** without starting OpenCode: the box reads OpenCode's database read-only, in both
  schemas (`session_list/engine_facts.rs`). Rows say "OpenCode" and name their computer.
- **Same IDs.** A conversation keeps its `ses_…` ID. Queues, send-once receipts, wake-ups, bots,
  Work Queue links, group seats, ownership and moves are keyed by that ID.
- **Read.** On first open the adapter takes the transcript once from `opencode session export`
  into the agents' store and checks message counts before using it. Until then, or if the check
  fails, it reads the export directly.
- **Continued** with the session's resume; OpenCode still has the full context.
- **Moves** between computers carry OpenCode's own payload (`session export`/`import`).
- Nothing is copied, rewritten or deleted in OpenCode's own database (`~/.local/share/opencode/opencode.db`).

## 5. Shared with the terminal's OpenCode

The server uses OpenCode's native data, config and state paths (XDG and database overrides
respected), so the terminal and Kuvo share one database and one credential store: Add Key and
Disconnect in either place affect both. Cache and temp stay inside Kuvo's folders.

- Kuvo's tools, permissions, skills and temp files are launch overlays, never writes to global
  settings. Never stop or adopt a terminal's server.
- OpenCode's background service (`serve --service`, which most of its commands start) takes up every
  conversation the shared database has under way, also those another server is running, so a command
  can run twice. A plain `serve`, as Kuvo starts its own, takes up none. So every agent Kuvo runs
  has `~/.kuvo-code/run/agents/commands` first on its PATH, with an `opencode` that becomes the
  person's own with `--standalone`: a server for that one command, on the same database and
  sign-ins (`opencode/from_agents.rs`; it's there only where OpenCode is installed). What only
  starts the service (`service start`, `service restart`, `pair`) isn't run, and says why. An
  OpenCode older than Kuvo runs gets its words unchanged. It starts with the person's own folders
  and settings. A person's own terminal still starts the service.
- What Kuvo gives its own server alone (`OPENCODE_CONFIG_CONTENT`, which has the key to Kuvo's tools,
  the password and its name) reaches no program the server starts. OpenCode reads them once, at its
  start, but passes its environment on to commands, MCP servers and formatters. Its hook for a
  command's environment covers commands alone, so a plugin of Kuvo's (`opencode/withheld.rs`, written
  to `run/agents/opencode-plugin`) deletes them from the server's own environment, and Kuvo uses a
  server only once it has. OpenCode's own terminals (`api/pty`) would still have them: Kuvo opens none,
  as the app's terminals are the box's.
- Only conversations Kuvo owns by recorded ID belong in its list, Insights and moves.
  Leave terminal sessions and titles alone. Removing a Kuvo conversation removes its
  record and ownership receipt. OpenCode keeps its row.
- Concurrent OAuth refresh relies on OpenCode's own cross-process lock in
  `XDG_STATE_HOME/opencode/locks`. Never renew a real token in a test; use synthetic keys.
- A credential whose provider, method or endpoint can't be verified is not activated in the
  terminal's account: Kuvo shows a reconnect notice instead. A remote MCP that differs from the
  terminal's definition gets no native OAuth grant or headers. Kuvo's relayed MCP servers use its
  relay credentials with native OAuth disabled.
- For the old store's checks and cleanup see [the migration](#3-what-stays-outside-the-agent).
  Never fall back to stale credentials or history after new work.

## 6. Risks

- Every OpenCode conversation shares one process, so a crash stops them all. The holder restarts
  it and the resume picks up.
- Each OpenCode upgrade must still match the database reader and the export format.
