# What Kuvo sends

Kuvo sends a short, fixed list of events so we can see whether it works: whether agents' turns
succeed and how long they take, whether updates land, what crashes, and which features people
use. This page is that list, exactly as the code has it: a test fails if Kuvo could send an
event or a property that isn't here.

## What is never sent

- **Your words or work:** no prompts, answers, messages, file contents, commands, search terms,
  folder or file names, project names, paths, or web addresses. Of what Kuvo's browser opens,
  only the number of pages in a day goes, never which pages or sites.
- **Error text:** no error messages and no crash messages. A failure goes as one of the fixed
  codes listed below; a crash goes as the version and commit Kuvo was built from, with its fixed
  phase and how long it had been running.
- **Other tools' files or accounts:** Kuvo never reads another program's files for this: not the
  sign-in, settings or account files of Claude Code, Codex, Antigravity, Grok Build or anything
  else, and no account IDs of any kind, hashed or not.
- **Names you chose:** your own agents, providers, MCP servers, skills and commands go out only as
  `custom` or `other`.
- **Your address:** Kuvo puts no IP address in an event. [How it's sent and kept](#how-its-sent-and-kept)
  explains what our server sees and adds.

Each computer gets a random ID of its own, tied to nothing, and your computers share one more
random ID so we can count setups rather than computers. These are the only IDs Kuvo sends.

## The switch

Nothing is recorded, kept or sent until the app has shown you its note about analytics, once for
all your computers: a small card at the window's bottom right, with Keep On, Turn Off and a link to
the privacy page. It closes with Keep On, its × or by itself after about two minutes of Kuvo's window being in
front (not while the pointer is over it), leaving analytics on; if the app quits before then, it's
shown again next time. After that, analytics are on unless you turn them off in Settings › General. There's one switch for all your
computers: turning it off on one turns it off on all of them. Turning it off sends one last
`analytics_preference_changed` and then nothing; anything waiting to be sent is deleted.

Kuvo also sends nothing when:

- the setting can't be read, or isn't one Kuvo understands;
- `DO_NOT_TRACK=1` is set, or `CI` is set (an automated build);
- it's a development build of Kuvo.

You can read what was sent from each computer in its sent log (`~/.kuvo-code/run/analytics/sent.log`),
which keeps the last 7 days.

## How it's sent and kept

Events go straight from the computer where they happen, in small batches every few minutes,
over HTTPS to our own server, which runs [OpenPanel](https://openpanel.dev). No other company's
analytics code is in Kuvo. Most events are kept in memory until they're sent and may be lost if
Kuvo stops; only failures, crashes and update steps wait on disk (at most 1,000 events or 1 MiB,
for 7 days). While sharing is on, a little local state in the same folder remembers a turn that
stopped at a limit (only the agent's fixed word and a hash of the model id), a routine that is
running and an agent task that is open, so their follow-up or finish can be sent after a restart;
turning sharing off deletes it.

<!-- retention:start -->
Cloudflare sees your full IP address as it passes the request to our server. We never store or
log the full address. Our server keeps at most the first 24 bits of an IPv4 address or the first
48 bits of an IPv6 address. For 6to4 addresses it uses `0.0.0.0` because those 48 bits include
a whole IPv4 address.

Starting with Kuvo 0.8.1, each event says whether this computer started the setup
(`setup_origin`). Only that computer's shortened address goes to OpenPanel to estimate
the country and roughly the region or city. Other computers, including sandboxes, and
any computer that can't tell use `0.0.0.0` for no location. Earlier versions still use
each computer's shortened address. We keep events and any shortened address and
location estimate for 30 days.

For 13 months we keep daily totals and a list of which events arrived, when and how many.
Neither includes IDs, addresses or other details.
<!-- retention:end -->

## The events

The list's version is 1 for each computer (`schema` on every event) and 1 for the app.
A number is sent only when it was measured: an unknown value is left out, never sent as 0.

<!-- events:start -->
### What every event carries

| Property | Values |
|---|---|
| `surface` | one of `box`, `desktop` |
| `schema` | the list's version, 0 to 1000 |
| `version` | a Kuvo version |
| `os` | one of `macos`, `linux`, `wsl`, `windows` |
| `cpu` | one of `arm64`, `x86_64`, `other` |
| `install_id` | a random ID |
| `setup_id` | a random ID |
| `setup_origin` | `true` or `false` |

## Sent by each computer

### `box_installed`

The first time Kuvo starts on a computer.

### `box_started`

Each time Kuvo starts: how long from process start until it serves, and how long after its own start each set-up step was done.

| Property | Values |
|---|---|
| `start_ms` | milliseconds, 0 to 604800000 |
| `home_ms` | milliseconds, 0 to 604800000 |
| `engine_ms` | milliseconds, 0 to 604800000 |
| `link_ms` | milliseconds, 0 to 604800000 |
| `agents_ms` | milliseconds, 0 to 604800000 |
| `server_ms` | milliseconds, 0 to 604800000 |

### `system_unclean_exit`

When Kuvo starts and finds its last run ended without stopping cleanly, with how long that run had been up.

| Property | Values |
|---|---|
| `previous_version` | a Kuvo version |
| `previous_uptime_s` | seconds, 0 to 31536000 |

### `system_crashed`

After Kuvo stopped on an internal error, sent when it next can: what it was doing and how long it had run. Never the error's text.

| Property | Values |
|---|---|
| `commit` | the commit Kuvo was built from |
| `phase` | one of `startup`, `turn`, `idle`, `update`, `other` |
| `uptime_s` | seconds, 0 to 31536000 |

### `system_operation_failed`

When one of Kuvo's own actions fails.

| Property | Values |
|---|---|
| `operation` | one of `agent_start`, `setup_publish`, `session_move`, `worktree_create`, `routine_start`, `notification` |
| `code` | one of `network`, `timeout`, `not_found`, `permission`, `disk_full`, `conflict`, `invalid`, `unavailable`, `other` |

### `system_stalled`

When Kuvo was unresponsive for 2 seconds or more, with where it was in its own code.

| Property | Values |
|---|---|
| `duration_ms` | milliseconds, 0 to 604800000 |
| `frames` | up to 16 names of Kuvo's own functions |
| `area` | one of `server`, `agents`, `work`, `setup`, `browser`, `update`, `other` |

### `daily_summary`

Once a day: memory and processor use, pauses and counts. `pages_opened` is how many pages Kuvo's browser opened, never which.

| Property | Values |
|---|---|
| `memory_mb_median` | megabytes, 0 to 1048576 |
| `memory_mb_max` | megabytes, 0 to 1048576 |
| `cpu_percent_mean` | percent of one core, 0 to 25600 |
| `cpu_percent_p95` | percent of one core, 0 to 25600 |
| `uptime_minutes` | minutes, 0 to 527040 |
| `pauses_100ms` | a count, 0 to 10000000 |
| `pauses_500ms` | a count, 0 to 10000000 |
| `pauses_2s` | a count, 0 to 10000000 |
| `pauses_10s` | a count, 0 to 10000000 |
| `turns` | a count, 0 to 10000000 |
| `turns_failed` | a count, 0 to 10000000 |
| `tool_calls` | a count, 0 to 10000000 |
| `routines` | a count, 0 to 10000000 |
| `notifications` | a count, 0 to 10000000 |
| `pages_opened` | a count, 0 to 10000000 |
| `setup_weeks` | weeks, 0 to 520 |

### `daily_inventory`

Once a day on each computer: how many computers your setup has, how many bots, wake-ups and agent accounts this computer has, and which of Kuvo's settings have a saved value here.

| Property | Values |
|---|---|
| `computers` | a count, 0 to 10000000 |
| `bots` | a count, 0 to 10000000 |
| `wake_ups` | a count, 0 to 10000000 |
| `agent_accounts` | a count, 0 to 10000000 |
| `changed_settings` | some of `agents_update_themselves`, `compaction`, `browser`, `git`, `time_zone`, `usage_display`, joined with commas |

### `turn_finished`

When an agent's turn ends, on the computer it ran on.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `provider` | one of `anthropic`, `openai`, `google`, `xai`, `cursor`, `opencode`, `deepseek`, `openrouter`, `mistral`, `groq`, `amazon_bedrock`, `azure`, `github_copilot`, `moonshot`, `zai`, `alibaba`, `ollama`, `lmstudio`, `custom`, `other` |
| `model` | a model on Kuvo's public price list, or `other` |
| `started_by` | one of `user`, `bot`, `wake_up`, `agent`, `continuation` |
| `end` | one of `completed`, `failed`, `cancelled`, `interrupted` |
| `cause` | one of `signed_out`, `auth_expired`, `auth_refused`, `permission_denied`, `model_not_found`, `model_unavailable`, `rate_limited`, `plan_limit`, `out_of_credit`, `context_too_long`, `overloaded`, `provider_error`, `bad_request`, `content_filtered`, `network`, `timeout`, `tool_failed`, `agent_exited`, `agent_missing`, `agent_start_failed`, `engine_failed`, `folder_missing`, `disk_full`, `protocol`, `other` |
| `retries_exhausted` | `true` or `false` |
| `duration_ms` | milliseconds, 0 to 604800000 |
| `queue_wait_ms` | milliseconds, 0 to 604800000 |
| `agent_start_ms` | milliseconds, 0 to 604800000 |
| `first_output_ms` | milliseconds, 0 to 604800000 |
| `tokens_input` | tokens, 0 to 10000000000 |
| `tokens_cached` | tokens, 0 to 10000000000 |
| `tokens_cache_written` | tokens, 0 to 10000000000 |
| `tokens_output` | tokens, 0 to 10000000000 |
| `cost_usd` | US dollars, 0 to 10000 |
| `tool_calls` | a count, 0 to 10000000 |
| `lines_added` | a count, 0 to 10000000 |
| `lines_removed` | a count, 0 to 10000000 |
| `commits` | a count, 0 to 10000000 |
| `pull_requests` | a count, 0 to 10000000 |

### `tool_used`

Once per turn for each kind of tool its agent used. Never arguments.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `tool` | one of `read`, `edit`, `write`, `shell`, `search`, `list`, `web_fetch`, `web_search`, `browser`, `mcp`, `subagent`, `todo`, `ask`, `plan`, `notebook`, `image`, `kuvo`, `other` |
| `calls` | a count, 0 to 10000000 |

### `turn_reverted`

When a turn's changes are taken back.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |

### `ask_finished`

When an agent's question or request for permission is settled.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `kind` | one of `question`, `permission` |
| `outcome` | one of `answered`, `cancelled` |
| `wait_ms` | milliseconds, 0 to 604800000 |

### `approval_decided`

When a request for permission is decided, or once per turn for automatic decisions.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `decision` | one of `once`, `always`, `reject` |
| `by` | one of `user`, `rule` |
| `count` | a count, 0 to 10000000 |

### `agent_sign_in`

Each step of signing an agent in or out.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `step` | one of `started`, `succeeded`, `failed`, `signed_out` |
| `method` | one of `browser`, `device_code`, `api_key` |
| `plan` | one of `subscription`, `api_key` |

### `limit_hit`

When an agent stops at a usage limit.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `provider` | one of `anthropic`, `openai`, `google`, `xai`, `cursor`, `opencode`, `deepseek`, `openrouter`, `mistral`, `groq`, `amazon_bedrock`, `azure`, `github_copilot`, `moonshot`, `zai`, `alibaba`, `ollama`, `lmstudio`, `custom`, `other` |
| `scope` | one of `provider`, `model` |

### `limit_followed`

The next turn after a limit: whether you switched or waited.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `choice` | one of `switched_model`, `switched_agent`, `waited` |
| `after_ms` | milliseconds, 0 to 604800000 |

### `conversation_compacted`

When a conversation is summarised to make room.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `trigger` | one of `auto`, `manual` |
| `tokens_before` | tokens, 0 to 10000000000 |
| `tokens_after` | tokens, 0 to 10000000000 |

### `agent_task_started`

When an agent hands a task to another agent.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |

### `agent_task_finished`

When that task ends.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `status` | one of `completed`, `failed`, `cancelled` |
| `duration_ms` | milliseconds, 0 to 604800000 |

### `agent_crashed`

When an agent's program ends during a turn.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |

### `agent_recovered`

When that agent next starts and works.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `antigravity`, `opencode` |
| `recovery_ms` | milliseconds, 0 to 604800000 |

### `provider_changed`

When a model provider is connected or disconnected.

| Property | Values |
|---|---|
| `provider` | one of `anthropic`, `openai`, `google`, `xai`, `cursor`, `opencode`, `deepseek`, `openrouter`, `mistral`, `groq`, `amazon_bedrock`, `azure`, `github_copilot`, `moonshot`, `zai`, `alibaba`, `ollama`, `lmstudio`, `custom`, `other` |
| `change` | one of `connected`, `disconnected` |

### `integration_status`

When an MCP server or integration connects, fails or drops.

| Property | Values |
|---|---|
| `name` | one of `github`, `gitlab`, `linear`, `notion`, `slack`, `jira`, `google_drive`, `gmail`, `google_calendar`, `figma`, `sentry`, `stripe`, `supabase`, `vercel`, `playwright`, `context7`, `kuvo`, `custom` |
| `state` | one of `connected`, `failed`, `dropped` |

### `feature_used`

When you use one of Kuvo's features.

| Property | Values |
|---|---|
| `feature` | one of `bot_created`, `wake_up_scheduled`, `watch_scheduled`, `work_queue_added`, `worktree_created`, `message_queued`, `message_steered`, `marketplace_installed`, `ask_aside` |

### `group_chat_opened`

When a group chat is created.

| Property | Values |
|---|---|
| `opener` | one of `user`, `bot` |

### `group_chat_started`

When a group chat receives its purpose.

### `group_chat_member_added`

When a member joins a group chat.

| Property | Values |
|---|---|
| `kind` | one of `bot`, `existing_session`, `fresh_session` |

### `group_chat_waited`

When a group chat waits for evidence or a missing participant.

| Property | Values |
|---|---|
| `kind` | one of `work`, `unavailable` |

### `group_chat_closed`

When a group chat ends.

| Property | Values |
|---|---|
| `end` | one of `decided`, `open`, `stopped`, `incomplete` |

### `group_chat_result_note`

When saving the result to the Work Queue changes status.

| Property | Values |
|---|---|
| `status` | one of `saved`, `pending`, `failed` |

### `group_chat_work`

When work proposed in a group chat changes status.

| Property | Values |
|---|---|
| `status` | one of `proposed`, `started`, `refused` |

### `routine_started`

When a bot's wake-up or scheduled run starts.

| Property | Values |
|---|---|
| `kind` | one of `one_off`, `repeating`, `watch` |
| `late_ms` | milliseconds, 0 to 604800000 |

### `routine_finished`

When it ends.

| Property | Values |
|---|---|
| `kind` | one of `one_off`, `repeating`, `watch` |
| `status` | one of `completed`, `failed` |
| `duration_ms` | milliseconds, 0 to 604800000 |

### `computer_connected`

The first time each run another of your computers is heard, and how long after Kuvo started.

| Property | Values |
|---|---|
| `connect_ms` | milliseconds, 0 to 604800000 |

### `computer_disconnected`

When this computer's link to the relay drops, with how long it had been connected and a fixed reason.

| Property | Values |
|---|---|
| `reason` | one of `network`, `sleep`, `quit`, `update`, `kicked`, `other` |
| `connected_s` | seconds, 0 to 31536000 |

### `update_step`

Each step of an update on a computer.

| Property | Values |
|---|---|
| `step` | one of `prepared`, `switched`, `health_failed`, `rolled_back`, `failed` |
| `code` | one of `network`, `signature`, `disk_full`, `stage`, `health_check`, `start_failed`, `other` |
| `from_version` | a Kuvo version |
| `to_version` | a Kuvo version |

### `setup_current`

Sent by the main computer when all your computers run a new version, with how long since the first did.

| Property | Values |
|---|---|
| `spread_ms` | milliseconds, 0 to 604800000 |
| `computers` | a count, 0 to 10000000 |

### `analytics_preference_changed`

When the analytics switch changes; turning it off sends this last, then nothing.

| Property | Values |
|---|---|
| `enabled` | `true` or `false` |

## Sent by the app, through its computer

### `app_started`

When the app opens, time from launch to a usable window and, when the Sessions list is shown then, to the first list drawn, with the area that opened first.

| Property | Values |
|---|---|
| `window_ms` | milliseconds, 0 to 604800000 |
| `first_list_ms` | milliseconds, 0 to 604800000 |
| `opened_area` | one of `sessions`, `home`, `settings`, `library`, `marketplace`, `other` |

### `notification_sent`

When the app hands a notification to the system or the system refuses to show it, never its words.

| Property | Values |
|---|---|
| `kind` | one of `turn_done`, `needs_you`, `ask`, `limit`, `bot`, `other` |
| `result` | one of `shown`, `failed` |
| `permission` | one of `allowed`, `denied`, `unavailable`, `unknown` |
| `foreground` | `true` or `false` |

### `update_now_shown`

When the app shows Update Now.

### `notification_acted`

When you click a notification.

| Property | Values |
|---|---|
| `kind` | one of `turn_done`, `needs_you`, `ask`, `limit`, `bot`, `other` |
<!-- events:end -->

## Relay capacity

Once a minute the relay writes one `relay_capacity` line to its server log. It counts open
WebSocket connections (`connections`) and the bytes in WebSocket messages received (`bytes_in`)
and sent (`bytes_out`) since the previous line, including relay protocol messages but excluding
WebSocket framing and control frames. These server-wide totals have no breakdown by person,
computer, account or address. They are independent of the app's usage switch and stay out of OpenPanel.

## How buyers heard about Kuvo

After an account's first purchase the app may ask how you heard about Kuvo. Only an answer you give
is sent, to the account service, which adds one to a total for that answer (or for your own words, up
to 60 characters) and keeps neither your account nor the time with it. Your purchase keeps only that
it was answered. Closing the card or leaving it alone sends nothing. This has nothing to do with the
app's usage switch and stays out of OpenPanel.
