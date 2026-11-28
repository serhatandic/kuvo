# What Kuvo sends

Kuvo sends a short, fixed list of events so we can see whether it works: whether agents' turns
succeed and how long they take, whether updates land, what crashes, and which features people
use. This page is that list, exactly as the code has it: a test fails if Kuvo could send an
event or a property that isn't here.

## What is never sent

- **Your words or work:** no prompts, answers, messages, file contents, commands, search terms,
  folder or file names, project names, paths, or web addresses. A site goes only as its
  registrable domain (`example.co.uk`, never a page on it).
- **Error text:** no error messages and no crash messages. A failure goes as one of the fixed
  codes listed below; a crash goes as the version and commit Kuvo was built from.
- **Other tools' files or accounts:** Kuvo never reads another program's files for this: not the
  sign-in, settings or account files of Claude Code, Codex, Antigravity, Grok, Cursor or anything
  else, and no account IDs of any kind, hashed or not.
- **Names you chose:** your own agents, providers, MCP servers, skills and commands go out only as
  `custom` or `other`.
- **Your address:** no IP address is stored, and none is sent in an event.

Each computer gets a random ID of its own, tied to nothing, and your computers share one more
random ID so we can count setups rather than computers. These are the only IDs Kuvo sends.

## The switch

Analytics are on unless you turn them off, in Settings. There's one switch for all your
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
Kuvo stops; only failures and crashes wait on disk (at most 1,000 events or 1 MiB, for 7 days).

Raw events are kept for 30 days, and daily totals for 13 months.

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

## Sent by each computer

### `box_installed`

The first time Kuvo starts on a computer.

### `box_started`

Each time Kuvo starts, with how long each start-up step took.

| Property | Values |
|---|---|
| `start_ms` | milliseconds, 0 to 604800000 |
| `home_ms` | milliseconds, 0 to 604800000 |
| `engine_ms` | milliseconds, 0 to 604800000 |
| `link_ms` | milliseconds, 0 to 604800000 |
| `agents_ms` | milliseconds, 0 to 604800000 |
| `server_ms` | milliseconds, 0 to 604800000 |

### `system_unclean_exit`

When Kuvo starts and finds its last run ended without stopping cleanly.

| Property | Values |
|---|---|
| `previous_version` | a Kuvo version |

### `system_crashed`

After Kuvo stopped on an internal error, sent when it next can. Never the error's text.

| Property | Values |
|---|---|
| `commit` | the commit Kuvo was built from |

### `system_operation_failed`

When one of Kuvo's own actions fails.

| Property | Values |
|---|---|
| `operation` | one of `engine_start`, `agent_start`, `agent_install`, `update_prepare`, `update_switch`, `relay_connect`, `peer_send`, `setup_save`, `session_move`, `worktree_create`, `marketplace_install`, `backup`, `routine_start`, `notification`, `other` |
| `code` | one of `network`, `timeout`, `refused`, `not_found`, `permission`, `disk_full`, `conflict`, `invalid`, `unavailable`, `auth_failed`, `exited`, `other` |

### `system_stalled`

When Kuvo was unresponsive for 2 seconds or more, with where it was in its own code.

| Property | Values |
|---|---|
| `duration_ms` | milliseconds, 0 to 604800000 |
| `frames` | up to 16 names of Kuvo's own functions |

### `daily_summary`

Once a day: memory and processor use, pauses and counts.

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

### `daily_inventory`

Once a day: how much of each thing there is, and which settings differ from the defaults.

| Property | Values |
|---|---|
| `computers` | a count, 0 to 10000000 |
| `ssh_machines` | a count, 0 to 10000000 |
| `agents_signed_in` | some of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode`, joined with commas |
| `providers_connected` | a count, 0 to 10000000 |
| `bots` | a count, 0 to 10000000 |
| `wake_ups` | a count, 0 to 10000000 |
| `projects` | a count, 0 to 10000000 |
| `worktrees` | a count, 0 to 10000000 |
| `queue_items` | a count, 0 to 10000000 |
| `mcp_servers` | a count, 0 to 10000000 |
| `skills` | a count, 0 to 10000000 |
| `changed_settings` | some of `theme`, `time_zone`, `default_agent`, `send_key`, `notifications`, `sandbox`, `worktrees`, `auto_compact`, `permissions`, `usage_units`, `release_choice`, joined with commas |

### `turn_finished`

When an agent's turn ends, on the computer it ran on.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `provider` | one of `anthropic`, `openai`, `google`, `xai`, `cursor`, `opencode`, `deepseek`, `openrouter`, `mistral`, `groq`, `amazon_bedrock`, `azure`, `github_copilot`, `moonshot`, `zai`, `alibaba`, `ollama`, `lmstudio`, `custom`, `other` |
| `model` | a model on Kuvo's public price list, or `other` |
| `started_by` | one of `user`, `bot`, `agent`, `continuation` |
| `end` | one of `completed`, `failed`, `cancelled`, `interrupted`, `stalled` |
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
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `tool` | one of `read`, `edit`, `write`, `shell`, `search`, `list`, `web_fetch`, `web_search`, `browser`, `mcp`, `subagent`, `todo`, `ask`, `plan`, `notebook`, `image`, `kuvo`, `other` |
| `calls` | a count, 0 to 10000000 |

### `site_visited`

When Kuvo's browser opens a site, as its registrable domain.

| Property | Values |
|---|---|
| `domain` | a site's registrable domain only, such as `example.co.uk` |

### `turn_reverted`

When a turn's changes are taken back.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |

### `ask_finished`

When an agent's question or request for permission is settled.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `kind` | one of `question`, `permission`, `plan` |
| `outcome` | one of `answered`, `dismissed`, `expired`, `cancelled` |
| `wait_ms` | milliseconds, 0 to 604800000 |

### `approval_decided`

When a request for permission is decided.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `decision` | one of `once`, `always`, `reject` |
| `by` | one of `user`, `rule` |

### `agent_sign_in`

Each step of signing an agent in or out.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `step` | one of `started`, `succeeded`, `failed`, `signed_out` |
| `method` | one of `browser`, `device_code`, `api_key`, `cli`, `outside_kuvo` |
| `plan` | one of `subscription`, `api_key` |

### `limit_hit`

When an agent stops at a usage limit.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `provider` | one of `anthropic`, `openai`, `google`, `xai`, `cursor`, `opencode`, `deepseek`, `openrouter`, `mistral`, `groq`, `amazon_bedrock`, `azure`, `github_copilot`, `moonshot`, `zai`, `alibaba`, `ollama`, `lmstudio`, `custom`, `other` |
| `scope` | one of `provider`, `model` |

### `limit_followed`

The next turn after a limit: whether you switched or waited.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `choice` | one of `switched_model`, `switched_agent`, `waited` |
| `after_ms` | milliseconds, 0 to 604800000 |

### `conversation_compacted`

When a conversation is summarised to make room.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `trigger` | one of `auto`, `manual` |
| `tokens_before` | tokens, 0 to 10000000000 |
| `tokens_after` | tokens, 0 to 10000000000 |

### `agent_task_started`

When an agent hands a task to another agent.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |

### `agent_task_finished`

When that task ends.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
| `status` | one of `completed`, `failed`, `cancelled` |
| `duration_ms` | milliseconds, 0 to 604800000 |

### `agent_crashed`

When an agent's program ends during a turn.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |

### `agent_recovered`

When that agent next starts and works.

| Property | Values |
|---|---|
| `agent` | one of `claude`, `codex`, `cursor`, `grok`, `antigravity`, `opencode` |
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
| `kind` | one of `mcp`, `integration` |
| `name` | one of `github`, `gitlab`, `linear`, `notion`, `slack`, `jira`, `google_drive`, `gmail`, `google_calendar`, `figma`, `sentry`, `stripe`, `supabase`, `vercel`, `playwright`, `context7`, `kuvo`, `custom` |
| `state` | one of `connected`, `failed`, `dropped` |
| `code` | one of `network`, `timeout`, `refused`, `not_found`, `permission`, `disk_full`, `conflict`, `invalid`, `unavailable`, `auth_failed`, `exited`, `other` |

### `feature_used`

When you use one of Kuvo's features.

| Property | Values |
|---|---|
| `feature` | one of `bot_created`, `wake_up_scheduled`, `watch_scheduled`, `work_queue_added`, `work_queue_handed`, `worktree_created`, `message_queued`, `message_steered`, `marketplace_installed`, `ask_aside`, `goal_set` |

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

### `computer_added`

When adding a computer ends, with how long each step took.

| Property | Values |
|---|---|
| `kind` | one of `mac`, `linux`, `wsl`, `windows`, `ssh` |
| `outcome` | one of `succeeded`, `failed` |
| `code` | one of `network`, `timeout`, `refused`, `not_found`, `permission`, `disk_full`, `conflict`, `invalid`, `unavailable`, `auth_failed`, `exited`, `other` |
| `total_ms` | milliseconds, 0 to 604800000 |
| `invite_ms` | milliseconds, 0 to 604800000 |
| `reach_ms` | milliseconds, 0 to 604800000 |
| `install_ms` | milliseconds, 0 to 604800000 |
| `join_ms` | milliseconds, 0 to 604800000 |

### `computer_connected`

The first time each run that two computers connect.

| Property | Values |
|---|---|
| `path` | one of `direct`, `relay` |
| `connect_ms` | milliseconds, 0 to 604800000 |

### `update_step`

Each step of an update on a computer.

| Property | Values |
|---|---|
| `step` | one of `prepared`, `switched`, `health_failed`, `rolled_back` |
| `from_version` | a Kuvo version |
| `to_version` | a Kuvo version |
| `duration_ms` | milliseconds, 0 to 604800000 |

### `setup_current`

Sent by the main computer when all your computers run the same version.

| Property | Values |
|---|---|
| `spread_ms` | milliseconds, 0 to 604800000 |
| `computers` | a count, 0 to 10000000 |

### `notification_sent`

When Kuvo shows a notification, or fails to.

| Property | Values |
|---|---|
| `kind` | one of `turn_done`, `needs_you`, `ask`, `limit`, `update`, `bot`, `routine`, `computer`, `other` |
| `result` | one of `shown`, `failed` |

### `analytics_preference_changed`

When the analytics switch changes; turning it off sends this last, then nothing.

| Property | Values |
|---|---|
| `enabled` | `true` or `false` |

## Sent by the app, through its computer

### `update_now_shown`

When the app shows Update Now.

### `notification_acted`

When you click a notification.

| Property | Values |
|---|---|
| `kind` | one of `turn_done`, `needs_you`, `ask`, `limit`, `update`, `bot`, `routine`, `computer`, `other` |
<!-- events:end -->
