# Coding-agent accounts

How a coding agent's sign-in is kept, renewed, read for usage and updated. Code:
`box/crates/kuvo_agents` and `box/crates/kuvo_services/src/usage`.

## The model

**An account is one coding agent, pointed at one folder, on one box.** Every account has the same
controls (add, sign in, sign in again, remove) and the same paths for running, renewing and
reading usage. The box owns the list; clients draw it (the account picker, first run).

- **The first account is the agent's own sign-in, in its own folder**, the one Terminal uses, on
  every box (Mac, Linux, hosted sandbox). The agent renews it itself. Kuvo never copies,
  refreshes or rewrites a credential.
- **Each added account is the same agent pointed at a folder of its own**
  (`agents/<kind>/accounts/<id>`), through the agent's supported switch, signed in with the
  agent's own sign-in.
- The first account keeps the provider ID `<base>`, so sessions, bots and model choices keep it.
  Added accounts are `<base>@<id>`.
- **Removing an added account** first signs it out through the agent, in its folder (`codex logout`,
  `claude auth logout`). The Keychain or keyring entry tied to that folder goes
  too, then the folder. The first account isn't removed: signing out of it signs out Terminal
  too, and the app says so.

| Agent | The switch | First account's folder | Sign-in (here / from another device) |
|---|---|---|---|
| Codex | `CODEX_HOME` | `$CODEX_HOME` or `~/.codex` | app-server `account/login/start`: browser / device code |
| Claude | `CLAUDE_CONFIG_DIR` (also names the Mac Keychain item) | `$CLAUDE_CONFIG_DIR` or `~/.claude` | `claude auth login`: browser / code paste-back |
| Grok Build (`cursor`) | the SDK's key store, one per account | `agents/cursor` (the SDK has no Terminal sign-in) | SDK browser login, or a pasted key |
| Antigravity | `GEMINI_HOME` | a private folder (`agy` shares one keyring entry across folders) | `agy acp --login`: browser code paste-back |

Kuvo ran Grok's own command line (`grok-cli`) until December 2026. Its conversations stay to read
and go on with another model (`Provider::retired`), its past usage stays in the totals, and its
program, sign-ins and accounts' folders are left as they are.

## Rules that must hold

1. **Kuvo's own sign-in screen only drives the agent's native login.** It works from another
   computer too, and never makes a token. One sign-in path per agent (no managed-renewal path).
2. **Sign-in runs on the box that owns the account.** The client opens the page, or shows the
   device code or a field to paste a code back into. Nothing is carried between boxes. An ended
   sign-in shows **Sign in again**.
3. **The sandbox (Auto mode) opens the agent's own folder to the agent**, read and write. It
   guards against accidents, not hostile agents (Full Access sessions run outside it anyway).
   On a Mac the sandbox lets Apple's `security` tool write the login Keychain (the keychain file
   and the copy saved beside it, nothing else), so Claude Code renews its sign-in itself, with no
   plaintext fallback. That tool could also remove items: accepted. On Linux, Landlock grants the
   agent's own folder whole (`~/.claude`'s `.credentials.json` is renewed there).
4. **Linux is the same as a Mac:** the first account is in the agent's own folder, not Kuvo's.

## Usage

The usage reader fingerprints each account's sign-in to notice when it changes.
- **Codex:** a short `codex app-server`: `account/rateLimits/read` gives windows, credits, reset
  credits and account. `account/rateLimitResetCredit/consume` spends a reset, with the box
  journal's request as Codex's idempotency key.
- **Claude:** Kuvo asks the installed Claude Code CLI for `get_usage` with `skip_behaviors` set to
  true. Where Claude Code keeps OAuth credentials in a file, Kuvo can also check and use reset
  grants through Anthropic's API.
- **Grok Build:** with the account's SDK key.
- **Antigravity (`agy`):** only its own server while it runs (`RetrieveUserQuotaSummary`,
  `GetUserStatus` on its loopback port, with the CSRF token `agy` started it with), no credential
  sent; a ↻ opens `agy` briefly where it's idle. Google's terms let no other program use an
  Antigravity sign-in, so Kuvo never reads one and never asks a Google host. Who the account is
  comes from `agy` (`GetUserStatus`'s address, hashed as every identity), so one account signed in
  on several computers is one row; it's kept for that sign-in between runs.

See [usage readings](usage-readings.md) for how readings are merged and shown.

## Install and Antigravity

Each agent runs from **its own normal install**. Where it isn't installed, **Install** runs the
maker's installer. Antigravity is Google's `agy` CLI, run as `agy acp --gemini-dir <home>
--app-data-dir antigravity-acp`, installed with
`curl -fsSL https://antigravity.google/cli/install.sh | bash` (`~/.local/bin/agy`), updated with
`agy update`.

**An install or sign-in someone asked for always ends**, done or with why (`why.rs`), and never by
a time limit:
- **What counts is movement** (`moving.rs`, `ChildGroup::work`). The box adds up what the
  installer's whole process group wrote to files and its processor time. 90 seconds with under 4 KB
  written and under 0.2 s of processor time is standing still, and so is half an hour of processor
  time alone. What it prints doesn't count, and time the computer slept doesn't either.
- **One more try by itself:** an install that stood still or lost the connection runs once more, after
  the installs beside it. They share the connection, and Codex's installer gives up after 5 minutes.
  A maker's installer starts from nothing. What Kuvo loads itself (Grok Build's runtime and SDK,
  OpenCode on Windows and rented computers) goes on from what's there (`download.rs`).
- **The box starting over in the middle:** `run/agents/installs/<agent>.json` names the installer. The
  next box stops it and installs again, once. What the program's files are isn't known until that install
  has looked at them; then everyone finds them, before clients are told.
- **A key given up is never saved** (`sign_in/keys.rs`). Its client names it as it adds it, and cancels it
  by that name as it does a sign-in; a cancel that overtakes its key counts. Everything before the save is
  dropped at once: the download, the program's start, the look-up of whose key it is. The adapter asks
  (`saving`) right before it writes, and from there on it's too late. An added account's key is also taken
  out of its folder until the account is made. OpenCode is handed no key given up while it starts.
- **Half a program is no program** (`program_updates/whole.rs`). Antigravity's installer copies straight
  to where `agy` goes, so a full disk, Cancel or a restart can leave half of it. After an installer ran,
  however it ended, the program counts only once it says its version. A file that doesn't is kept by its
  stamp in `run/agents/installs/halves.json` until it changes, and whatever looks for the program
  passes over it: the row says it isn't installed, and Install runs the installer. One that somebody
  else's installer left counts as half only where the system can't start it, tried twice. A slow
  program, or one that fails for a reason of its own, stays. The system also kills a whole program when
  memory runs out, so the same file is asked for its version again as the box starts, when someone
  reads the accounts (once in 30 seconds at most, while there is such a file) and before a session
  opens the agent. It counts again once it says it.
- **A sign-in** (`sign_in/starting.rs`) is there from the moment it's asked for. Its start answers
  within 5 seconds, and at once while something loads; its page comes with a later status. An agent
  that gives no page in 90 seconds, not counting what it loads, is stopped. A new start takes over from one
  still under way.
- **Priority:** what a person waits for runs at normal priority and doesn't wait for memory to
  free up. What Kuvo does by itself does both (`while_someone_waits`).

- **Private home:** every account, the first too, has its own GEMINI_HOME in Kuvo's folder. `agy`
  1.5 keeps one keyring sign-in for every home unless it believes it runs over SSH, so Kuvo starts
  it with `SSH_CONNECTION=127.0.0.1 0 127.0.0.1 0`: it then keeps the sign-in in a file of that home.
- **Sign-in:** `agy acp … --login` prints Google's page and takes the code it ends on (pasted in
  Kuvo's sheet, from any device). Once it exits cleanly, `agy` is asked to use the sign-in and
  list the account's models; only then is it signed in, noted in
  `antigravity-acp/kuvo-sign-in.json` (an id of Kuvo's, never a secret).
- **Sign-out and removal:** ACP `logout`, then Kuvo's note and model list go.
- **Models:** as the account's session lists them; Claude and GPT models are named
  "Claude Opus 5.5 (Antigravity)", "GPT-6.2 Sol (Antigravity)", apart from Claude Code's and Codex's.
- **Google's earlier agent** (1.3, which accounts signed in before `agy` ran on) isn't run. As a
  box starts, what it still runs is stopped, Kuvo's install of it goes from Antigravity's folder,
  and an account signed in only on it is signed out: its `acp_token.json` and the model list kept
  under it go. Its conversations go on with `agy` at their next message, once `agy` is installed
  and signed in.

## Updates and notices

**Settings › Updates › Coding agents** is one choice for every computer (`kuvo_setup::choices`,
`agentUpdates`), kept on each as `themselves` and `all` in the settings' `agent-updates`. **When I say so** is the default.
- **When I say so:** Kuvo starts each agent with its own updater turned off where it can. Settings shows the
  installed and newest version, with **Update**. When a newer version is out, the box raises
  "Codex 0.x is available" with an Update action.
- **By itself:** the box updates each agent its installer can update once a newer version is out (a
  running turn finishes on the old one), and those with an updater of their own may be first.
  Afterwards the box says "Codex updated to 0.x". One that's the person's to update (a version
  manager's, a project's) says so on the page.
- **By itself, early versions too:** the agents that have early versions (Claude Code, Codex) get
  those as well, which the box downloads into its own store (`program_updates::Early`). One taken
  back to its normal version is `except`: it stays there until an early one is asked for again.
- One notice per version, kept until updated or dismissed. The box checks each installed agent's
  newest version as accounts are read and daily, words the notices and keeps them in
  `<agents home>/update-notices.json` (PROTOCOL.md "Notifications"). The bell follows
  `kuvo/setup/notices/events`; seen and dismissed state is shared across computers. The legacy
  updater endpoint remains an unread-only view.
- Using an agent in Terminal can still update a shared install; Kuvo then notices the new version.

| Agent | Turn its updater off | Newest version from |
|---|---|---|
| Claude Code | `DISABLE_AUTOUPDATER=1` | `claude update` channel (npm `@anthropic-ai/claude-code`) |
| Codex | `check_for_update_on_startup=false` | npm `@openai/codex` / GitHub releases |
| Antigravity (`agy`) | `AGY_CLI_DISABLE_AUTO_UPDATE=1` | Google's feed `https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/<os>_<arch>.json` (`version`) |
| Grok Build's SDK | n/a: a library inside Kuvo | updates with Kuvo's releases; no notice |

See [Coding agents](../upstreams.md#coding-agents) for the pin of Grok Build's SDK and the programs
Kuvo runs directly.

## First run and existing sign-ins

First run shows an agent already signed in natively as added, with its account name or email and
plan; agents not signed in get the in-place sign-in. There is no step that copies a sign-in into
Kuvo's folder.

On update, once and automatically per box, an older layout is moved to the agent's own folder:
- **Codex on a Mac:** already the agent's own folder. Nothing moves.
- **Codex, Claude on Linux** (old `agents/<kind>/home`): the conversations move into the
  agent's own folder so sessions keep their threads. If that folder has no sign-in, the old one
  moves there (moved, not copied). If it has one, that stays the first account and the old one
  becomes an added account, "Earlier sign-in".
- **Claude on a Mac:** a `setup-token` token or Kuvo's Console folder. If `~/.claude` is signed
  in, it is used and the token deleted; if not, the token keeps working, marked "Sign in again to
  see your plan's usage". The Console folder becomes an added account.
- **Grok Build:** unchanged.
