# What Kuvo keeps

Every kind of file in Kuvo’s home, how it grows, how large one gets and what ends it. Written from `box/crates/kuvo_store/src/declarations/kept/places.rs` by `KUVO_TEST_WRITE_KEPT=1 scripts/cargo-box.sh test -p kuvo_store --test kept the_page`: change it there. `*` is a part of one name, `{a,b}` one of these, `**` any folders, and a `/` at the end everything in there. What each file holds, and which versions read it, is in [Storage and message version inventory](stored-formats.md).

Our test builds refuse a file or a table that isn’t here, or one past its size. A released Kuvo never does: nothing fails, waits or is dropped for its size.

| Place | Written | Largest | What ends it |
| --- | --- | --- | --- |
| `folder-version.json` | whole | 4 KB | Kuvo's folder: there's one |
| `active-release` | whole | 16 KB | Kuvo's folder: there's one |
| `box.json` | whole | 256 KB | Kuvo's folder: there's one |
| `boxes.json` | whole | 1 MB | The next install |
| `.folder-upgrade.lock*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `.folder-upgrade.lock*/*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `bots.json` | whole | 1 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `phone-link.json` | whole | 1 MB | Its saved computers are added or taken off |
| `phone-link.json.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `opencode-files/` | by others | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `engine/` | by others | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `chats/` | by others | — | The person's own |
| `exports/` | by others | — | The person's own |
| `ssh/` | by others | — | Kuvo is removed |
| `updater/{state,runs}.json` | whole | 16 KB | Kuvo's folder: there's one |
| `updater/` | by others | — | A newer updater has proved itself |
| `machine-id` | whole | 1 KB | Kuvo's folder: there's one |
| `machines.json` | whole | 64 KB | Kuvo's folder: there's one |
| `refused-writes.txt` | whole | 1 MB | A test's own |
| `bin/` | by others | — | The version it belongs to is replaced |
| `versions/` | by others | — | Neither it nor the one before runs any more |
| `rescue/` | by others | — | Replaced by the next version |
| `helper/` | by others | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `app/` | by others | — | Replaced by the next version |
| `build/` | by others | — | Replaced by the next version |
| `cache/` | by others | — | It can be made again: Storage clears it |
| `tools/` | by others | — | The tool is replaced or removed |
| `tools-pinned/` | by others | — | The tool is replaced or removed |
| `tmp/` | by others | — | 14 days |
| `t/` | by others | — | 14 days |
| `trash/` | by others | — | 30 days |
| `state/` | by others | — | The program that keeps it is removed |
| `moved-*/` | by others | — | The move is over |
| `workspace/` | by others | — | The person's own |
| `backups/` | by others | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `**/.kuvo-write-*` | by others | — | Its file is in place, or the next start |
| `agents/native-removals/retiring/` | by others | — | The detached session folder is removed, retried after a stop |
| `agents/native-removals/*.json` | one each | 256 KB | Until deletion succeeds, a session claims the thread, the session returns, the account is removed or 30 days pass |
| `agents/accounts.json` | whole | 256 KB | Kuvo's folder: there's one |
| `agents/removed.json` | whole | 64 KB | Kuvo's folder: there's one |
| `agents/{limits,limits-peers,limits-resets}.json` | whole | 512 KB | Its account or computer is removed |
| `agents/update-notices.json` | whole | 64 KB | Kuvo's folder: there's one |
| `agents/attachment-uses.sqlite` | by rows | — | Kuvo's folder: there's one |
| `agents/attachment-uses.sqlite.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `agents/claude/` | by others | — | The account is removed |
| `agents/codex/` | by others | — | The account is removed |
| `agents/cursor/` | by others | — | The account is removed, or its conversation deleted |
| `agents/grok/` | by others | — | The account is removed |
| `agents/antigravity/` | by others | — | The account is removed |
| `agents/gemini/` | by others | — | The account is removed |
| `agents/copilot/` | by others | — | The account is removed |
| `agents/opencode/` | by others | — | The account is removed |
| `agents/cache/` | by others | — | It can be made again: Storage clears it |
| `agents/runtime/` | by others | — | The next version of the program |
| `agents/skills/` | by others | — | The skill is removed |
| `agents/snapshots/` | by others | — | 7 days |
| `agents/subagents/**` | one each | 256 KB | No conversation starts with them any more |
| `agents/sessions/*/session.json` | whole | 256 KB | Its conversation is deleted |
| `agents/sessions/*/agent.json` | whole | 8 MB | Its conversation is deleted |
| `agents/sessions/*/ask-replies/*.json` | one each | 1 MB | Its conversation is deleted |
| `agents/sessions/*/ask-times.json` | whole | 64 KB | Its conversation is deleted |
| `agents/sessions/*/sent-answers-v1/*.json` | one each | 16 KB | The agent has the answer |
| `agents/sessions/*/open-questions-v1/*.json` | one each | 256 KB | The question is answered |
| `agents/sessions/*/memory/*` | one each | 1 MB | No undo of the last 7 days needs it |
| `agents/sessions/*/edit-resend-v1.json` | one each | 1 MB | The edit is done or taken back |
| `agents/sessions/*/child-end-v1.json` | one each | 64 MB | The subagent’s final rows are saved |
| `agents/sessions/*/child-end-v1.damaged` | one each | 64 MB | The next damaged one takes its place or the conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | by rows | — | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | by rows | — | Its file is in place, or the next start |
| `agents/sessions/*/messages.json` | whole | 512 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `agents/sessions/.transcript-readers/*` | one each | 1 KB | Its session is deleted |
| `agents/sessions/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `agents/sessions/.*/*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `attachments/` | by others | — | Its conversation is deleted |
| `agents/usage/insights-2.sqlite` | by rows | — | Kuvo's folder: there's one |
| `agents/usage/{accepted-limits,accepted-limits-peers}.json` | whole | 256 KB | Kuvo's folder: there's one |
| `agents/usage/insights-kept-rust.json` | whole | 2 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `agents/usage/answers/*.json` | one each | 1 MB | 24 others are asked for |
| `agents/usage/peers.json` | whole | 1 MB | The computer is removed |
| `agents/usage/settings.json` | whole | 16 KB | Kuvo's folder: there's one |
| `agents/usage/limits-peers.json` | whole | 256 KB | The computer is removed |
| `agents/usage/pricing/*.json` | whole | 8 MB | Replaced by the next price list |
| `artifacts/artifacts.db` | by rows | — | Kuvo's folder: there's one |
| `artifacts/{settings,citations-v1}.json` | whole | 2 MB | Its conversation is deleted |
| `artifacts/citations-changes-v1.jsonl` | by lines | 256 KB | It's folded into its file |
| `artifacts/restore-intent.json` | whole | 256 KB | It's restored |
| `artifacts/{log,log.brought}/*.jsonl` | one each | 64 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `artifacts/index-v1.sqlite` | by rows | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `artifacts/key` | one each | 1 KB | Kuvo's folder: there's one |
| `artifacts/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `artifacts/copies/` | by others | — | 30 days after the file is gone, unless something still names it |
| `library/log.jsonl` | by lines | 64 MB | It's rewritten with only what's still there |
| `library/backfill.json` | whole | 4 KB | Kuvo's folder: there's one |
| `library/peers/**` | one each | 4 MB | The computer is removed |
| `library/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `library/{images,previews,thumbnails}/` | by others | — | Its Library item is removed |
| `bots/deleted.json` | whole | 64 KB | Kuvo's folder: there's one |
| `bots/kit.json` | whole | 64 KB | Kuvo's folder: there's one |
| `bots/personalities.json` | whole | 256 KB | Kuvo's folder: there's one |
| `bots/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `bots/*/MEMORY.md` | one each | 1 MB | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/*.json` | one each | 256 KB | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/{archive-,}memory*/**` | one each | 1 MB | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/memory-copies/**` | one each | 1 MB | 30 days |
| `bots/*/*.md` | one each | 1 MB | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/{directory,session,timezone,zoneinfo,zone,via,paused,memory-brought,memory-sort,memory-tidied}` | one each | 256 KB | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/groups/*.md` | one each | 1 MB | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/{wakes,watches,summaries}/**` | one each | 256 KB | An earlier version's: it's taken in, or removed once an update from it is over |
| `bots/*/.import-*/` | by others | — | Its file is in place, or the next start |
| `bots/.making` | one each | 4 KB | Its file is in place, or the next start |
| `bots/*/.making` | one each | 4 KB | Its file is in place, or the next start |
| `bots/*/skills/` | by others | — | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/workspace/` | by others | — | Its bot is deleted, and 30 days in the trash are over |
| `bots/*/conversation/` | by others | — | The bot's move is over |
| `group_chats/group_chats-1.sqlite` | by rows | — | Kuvo's folder: there's one |
| `group_chats/` | by others | — | The group chat is deleted |
| `groups/` | by others | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `wakes/wakes.db` | by rows | — | Kuvo's folder: there's one |
| `wakes/` | by others | — | Its bot or conversation is deleted |
| `box/settings.db` | by rows | — | Kuvo's folder: there's one |
| `box/settings-*.db` | by rows | — | The next start with a whole one |
| `box/vault/vault.db` | by rows | — | Kuvo's folder: there's one |
| `box/project-starts.json` | whole | 4 KB | Kuvo's folder: there's one |
| `box/kind` | whole | 1 KB | Kuvo's folder: there's one |
| `box/keychain.json` | whole | 256 KB | Kuvo's folder: there's one |
| `box/vault/activity.jsonl` | by lines | 1 MB | Its oldest half goes |
| `box/vault/lists/*.db` | by rows | — | Its list is over |
| `box/vault/rebuilding.db` | by rows | — | A confirmed Vault rebuild finishes |
| `box/vault/damaged*/` | by others | — | A later start keeps the newest and any that could still hold a password |
| `box/vault/setting-aside/` | by others | — | A confirmed Vault rebuild finishes |
| `box/vault/**` | one each | 4 MB | Its item is deleted |
| `box/keys/**` | one each | 64 KB | The computer leaves the setup |
| `box/bot-keys/**` | one each | 64 KB | Its bot is deleted, and 30 days in the trash are over |
| `box/marketplace/skill-files-v1/*` | one each | 64 MB | No installed skill names it |
| `box/marketplace/skill-drafts-v1/**` | one each | 64 MB | It's added or closed |
| `box/marketplace/catalog-signed-v1.json` | whole | 16 MB | Replaced by the next one |
| `box/marketplace/catalog-v1.json` | whole | 16 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `box/marketplace/{mcp-projection-v1,mcp-relay-v1,mcp-tools-v1,removed-skills,standalone-v1}.json` | whole | 8 MB | It's removed from Kuvo |
| `box/marketplace/{off-here-v1,removed-here-v1,refusals-v1,restored-skills}/*` | one each | 64 KB | The app is added again or removed everywhere |
| `box/marketplace/*.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `box/worktrees.json` | whole | 2 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `box/placements.json` | whole | 512 KB | The project's copy is removed |
| `box/placements/` | by others | — | The placement is over |
| `box/put-away/` | by others | — | A week after the worktree returns or its last conversation goes, or on agreed deletion |
| `box/put-away-git/` | by others | — | One private pack and v1 saved.json per worktree, removed when its saved copy expires or the move is undone |
| `box/kept-files/` | by others | — | The person takes them |
| `box/packs/` | by others | — | A day |
| `box/subagents-v1.json` | whole | 2 MB | They're removed in Settings |
| `box/legacy-opencode-subagents-v1/` | by others | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `box/adopted-from/` | by others | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `box/config-apply/receipts.json` | whole | 256 KB | Kuvo's folder: there's one |
| `box/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `box/*.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `box/*.lock.owner.json` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `box/projects.json` | whole | 512 KB | The project is removed |
| `box/asks-counted.json` | whole | 256 KB | 8 days |
| `box/{conversation-compaction,conversation-compaction-bots,conversation-compaction-sessions}.json` | whole | 256 KB | The choice is taken back |
| `box/{folders,git,instructions,instructions-unreadable,kuvo-updates,model-names,models,opencode,opencode-projected-mcp-v1,pages,permissions,permissions-later,time-zone,whats-new,work-queue-preferences}.json` | whole | 256 KB | Kuvo's folder: there's one |
| `box/{agents-update-themselves,approval,work}.json` | whole | 256 KB | An earlier version's: it's taken in, or removed once an update from it is over |
| `box/{projects-tidied,defaults-added,global-adopted,opencode-projected-v1,opencode-subagents-archived-v1,rehome}` | one each | 64 KB | Kuvo's folder: there's one |
| `config/` | by others | — | The person's own |
| `keys/` | by others | — | The person removes it |
| `integrations/` | by others | — | The integration is removed |
| `browser/visits.jsonl` | by lines | 1 MB | It's folded into history.json |
| `browser/history.json` | whole | 2 MB | 300 sites, or the person clears it |
| `browser/icons/*` | one each | 256 KB | Its site is forgotten or the history cleared |
| `browser/zoom/*` | one each | 4 KB | 300 sites, its site is forgotten, the history cleared or the zoom taken back |
| `browser/settings.json` | whole | 64 KB | Kuvo's folder: there's one |
| `browser/` | by others | — | The person clears it, or the next version of the browser |
| `data/opencode-migration/kept*.db` | by rows | — | Kuvo's folder: there's one |
| `data/` | by others | — | OpenCode's own |
| `search-index/conversations.sqlite` | by rows | — | Kuvo's folder: there's one |
| `search-index/conversations.sqlite.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `search-index/sandbox-*.sqlite` | by rows | — | The sandbox leaves, its rental ends or another computer takes the copy |
| `search-index/sandbox-*.sqlite.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `desktop/` | by others | — | Kuvo's folder: there's one |
| `updates/` | by others | — | The next version |
| `updates/start-fresh` | whole | 4 KB | The fresh home is whole |
| `updates/rehome/never-up` | whole | 1 KB | The Kuvo the move made has come up |
| `updates/rehome/tried` | whole | 1 KB | A move is done, or this Mac starts fresh |
| `updates/put-back.json` | whole | 4 MB | All of it is back, the earlier app's folder is gone, or 30 days |
| `run/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/.*/*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/*.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/*.pid` | one each | 1 KB | Its program ends |
| `run/{serve,update,update-engine-hold,next-resident,keeper,keeper-resident,keeper-restarts,keeper-feed,keeper-feed-failure,repair,app,app-attached,app-open-failed,app-opening,app-update,app-wipe-roots,agents-handover,helper-handover,seeded,host,engine}.json` | whole | 256 KB | Kuvo's folder: there's one |
| `run/{fleet-finished,fleet-ready,fleet-cannot,setup-card,setup-local-numbers,setup-relay-lease,set-up-on,welcomed}.json` | whole | 256 KB | Kuvo's folder: there's one |
| `run/{agents,mac-agents,mac-link,peer-reach,peer-reach-checked,peer-switches,reach-again,archived,bridge}.json` | whole | 1 MB | The computer is removed |
| `run/{answers,asks,at-computer,homes,oversight,pages,permissions,started-elsewhere,stopped,unanswering,vault-asks,work-awake,usage-attribution,marketplace-waits,mcp-sign-ins,skill-updates,tool-limits,tray,browser-install,browser-tabs}.json` | whole | 1 MB | What it's about is over |
| `run/browser-asks.json` | whole | 256 KB | It's answered |
| `run/group-chats-away.json` | whole | 1 KB | No part of another computer's chat is here |
| `run/bots-held/set-aside/` | by others | — | The person removes the unverified edits or clears Kuvo’s data |
| `run/bots-held/*.json` | one each | 1 MB | Its computer has it, or refused it |
| `run/{bots-held-taken,bots-left,bot-keys-left,edited}.json` | whole | 256 KB | Its bot is deleted, and 30 days in the trash are over |
| `run/deleted-downloads-v1.json` | whole | 256 KB | 7 days |
| `run/{letters-seen,refusals,sent,served,told}.json` | whole | 1 MB | 2 days |
| `run/{queues,typed-sent}.json` | whole | 32 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/link.json` | whole | 8 MB | Kuvo's folder: there's one |
| `run/storage-sizes.json` | whole | 1 MB | Someone looks at Storage an hour later: it's measured again |
| `run/peer-agents.json` | whole | 2 MB | The computer is removed |
| `run/peer-agents-changes.jsonl` | by lines | 512 KB | The whole file is written again at 256 KB |
| `run/agents-told.jsonl` | by lines | 2 MB | It's folded |
| `run/update-steps.jsonl` | by lines | 256 KB | The next update |
| `run/{serve,keeper,keeper-updates}.log` | by lines | 8 MB | Past 1 MB it starts again, once a day |
| `run/{browser,fleet-update,repair}.log` | by lines | 2 MB | It starts again each time, or at 500 KB |
| `run/{serve,keeper,keeper-updates,fleet-update}.log.1` | by lines | 2 MB | The next one |
| `run/link.{needed,seen,version}` | one each | 4 KB | Kuvo's folder: there's one |
| `run/launch.{env,notes}` | one each | 64 KB | Kuvo's folder: there's one |
| `run/serve.{answers,moving,needed,step}` | one each | 4 KB | Kuvo's folder: there's one |
| `run/socket.key` | one each | 1 KB | Kuvo's folder: there's one |
| `run/browser.next` | one each | 16 KB | The browser's next start |
| `run/resident-epoch` | one each | 1 KB | Kuvo's folder: there's one |
| `run/rescue-installed` | one each | 1 KB | Kuvo's folder: there's one |
| `run/keeper-room` | one each | 1 MB | Kuvo's folder: there's one |
| `run/{app-updating,keeper.asked,keeper.asked.*,keeper.taken,paused.low,updater.gives-way,wsl-task.keeper}` | one each | 1 KB | Kuvo's folder: there's one |
| `run/helper-trouble` | by others | — | Kuvo Helper starts Kuvo |
| `run/keeper-{update-step,check-now,check-peer,checking,handover,owner,rollback,stop,updater-owner,verified}` | one each | 16 KB | Kuvo's folder: there's one |
| `run/{removal-asked,removal-failed,removed,removing}.json` | whole | 256 KB | The computer is set up again |
| `run/{rental-broker,route-inventory,ended-sign-ins,models-due,named,session-settings,subagents-import-v1}.json` | whole | 1 MB | Kuvo's folder: there's one |
| `run/released-machines.json` | whole | 256 KB | The computer is updated |
| `run/{rental-boot-key,wsl-task,uninstall-stop,update-trial,test-storage-trial,test-setup-clock.json}` | one each | 16 KB | Kuvo's folder: there's one |
| `run/uninstall.log` | by lines | 1 MB | Kuvo is removed |
| `run/{off,paused,previous,attached,stopped}` | one each | 4 KB | Kuvo's folder: there's one |
| `run/browser-downloads-v1.key` | one each | 1 KB | Kuvo's folder: there's one |
| `run/ssh-agents-ready` | one each | 4 KB | Kuvo's folder: there's one |
| `run/older-mac` | one each | 4 KB | Kuvo's folder: there's one |
| `run/agents-renewing` | one each | 4 KB | Kuvo's folder: there's one |
| `run/{update-cannot,update-cannot-reason,update-startup-progress}` | one each | 4 KB | The update is over |
| `run/timer-fires/*.json` | one each | 64 KB | A developer's own |
| `run/*.sock` | one each | 1 KB | Its program ends |
| `run/account/**` | one each | 256 KB | Kuvo's folder: there's one |
| `run/activity/*.json` | one each | 256 KB | The computer is removed |
| `run/analytics/sent.log` | by lines | 2 MB | It's cut at 1 MB |
| `run/analytics/queue.jsonl` | by lines | 2 MB | It's sent, or 7 days |
| `run/analytics/{daily,identity,limits,routines,switch,tasks,versions}.json` | one each | 64 KB | Kuvo's folder: there's one |
| `run/analytics/{running,update-seen}` | one each | 4 KB | Kuvo's folder: there's one |
| `run/background-commands/*` | one each | 64 MB | 7 days after it ended |
| `run/bot-import/*.json` | one each | 4 MB | The import is over |
| `run/bots-seen/seen.json` | whole | 64 KB | The bot is deleted |
| `run/bots-made/*` | one each | 1 KB | Its bot is deleted, and 30 days in the trash are over |
| `run/bots-deleting/*.json` | one each | 16 KB | The bot is deleted everywhere |
| `run/deleted-downloads/**` | one each | 1024 MB | 7 days |
| `run/engine/catalog.json` | whole | 4 MB | Replaced by the next one |
| `run/feedback/local.json` | whole | 256 KB | It's sent or cleared |
| `run/fence/**` | one each | 256 KB | Kuvo's folder: there's one |
| `run/glance/asks.json` | one each | 256 KB | Kuvo's folder: there's one |
| `run/github-sign-in/**` | one each | 64 KB | The sign-in is over |
| `run/lists/sessions-v2.sqlite` | by rows | — | Kuvo's folder: there's one |
| `run/lists/sessions-corrupt/` | by others | — | The next damaged one takes its place |
| `run/lists/sessions-v1.sqlite` | by rows | — | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/lists/sessions.json` | whole | 32 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/messages/messages.db` | by rows | — | Kuvo's folder: there's one |
| `run/messages-mended/messages.db` | by rows | — | Kuvo's folder: there's one |
| `run/move-prompt-writes/*` | one each | 1 KB | Its message is written, or the next start |
| `run/moves/moved.json` | whole | 256 KB | 30 days |
| `run/moves/decisions/*.json` | one each | 16 KB | A year |
| `run/moves/decision-hints/*.json` | one each | 16 KB | A year |
| `run/moves/elsewhere.json` | whole | 256 KB | 3 minutes |
| `run/moves/left.json` | whole | 256 KB | 7 days |
| `run/moves/ended.json` | whole | 256 KB | 7 days |
| `run/moves/mov_*.json` | one each | 256 KB | The move is over |
| `run/moves/*/` | by others | — | The move is over |
| `run/moves/mov_*.cancel` | one each | 1 KB | The move is over |
| `run/trips/mov_*.json` | one each | 32 KB | A day unfinished, otherwise while away and one week for Undo |
| `run/trips/session-*` | one each | 1 KB | While the session is here and during Undo |
| `run/trips/*/closed` | one each | 1 KB | Until the comparison base expires |
| `run/trips/*/quiet` | one each | 1 KB | Until Undo expires |
| `run/trips/latest-*` | one each | 1 KB | Through the latest landing’s Undo week |
| `run/trips/*/listed.json` | one each | 4 KB | While the new placement is away |
| `run/trips/*/commits.json` | one each | 1 KB | Commit receipt until the visiting copy expires |
| `run/trips/*/commits-retry` | one each | 1 KB | Last unfinished offer until confirmed or the copy expires |
| `run/trips/*/commits-left` | one each | 1 KB | Until commits arrive or the landing expires |
| `run/trips/*/retired` | one each | 1 KB | A week in the trash |
| `run/trips/*/visitor` | one each | 1 KB | A comparison point while away or through Undo |
| `run/trips/*/accepted-*.json` | one each | 256 MB | One link per accepted return until the last copy retires and Undo ends |
| `run/trips/*/{first,base,original}.json` | one each | 256 MB | While away and one week for Undo |
| `run/trips/*/{sending,sent,pending,choice}.json` | one each | 4 KB | Through the transfer decision |
| `run/trips/*/first-*.json` | one each | 256 MB | At most six snapshots until the handoff |
| `run/trips/*/revisions-*.json` | one each | 256 MB | At most six local file revision lists until handoff |
| `run/trips/*/pass-*.json` | one each | 32 KB | At most six receipts until handoff |
| `run/trips/*/{admitted,aborted}` | one each | 1 KB | Until the trip is retired |
| `run/trips/*/settings/*` | one each | 1 MB | Up to twenty until the decision, any that no longer fit until the copy retires and its trash week ends |
| `run/trips/parts/` | by others | — | One day since receiving bytes |
| `run/trips/*/` | by others | — | Unfinished for a day, while away, or the Undo week |
| `run/trips/*/landing/state.json` | one each | 16 KB | A week after landing or the next landing here |
| `run/trips/*/landing/{land,undo,put-back}.json` | one each | 256 MB | Saved trees and conflicts through Undo |
| `run/trips/*/landing/` | by others | — | A week after landing or the next landing here |
| `run/notices/told.json` | whole | 512 KB | 300 notices, a day or up to a week for a sign-in wait |
| `run/notices/failures.json` | whole | 256 KB | 500 lines |
| `run/notices/{bell-state,pushed}.json` | one each | 256 KB | A day, up to a week for sign-in wait marks |
| `run/notices/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/outbox/order` | one each | 1 KB | One counter for the life of this computer |
| `run/outbox/order.lock` | one each | 1 KB | Empty or its holder's line; the lock itself stays |
| `run/outbox/sending/*` | one each | 64 MB | It's delivered, or can't be any more |
| `run/outbox/**` | one each | 64 MB | It's delivered, or can't be any more |
| `run/owned-data/mutations/*.json` | one each | 256 KB | A year |
| `run/owned-data/forward-origins/*.json` | one each | 256 KB | A year |
| `run/{settings-not-taken,settings-not-taken-earlier}.json` | whole | 2 MB | 20 newer ones |
| `run/owned-data/edit-outbox/*.json` | one each | 256 KB | A year after it's settled |
| `run/owned-data/outgoing/` | by others | — | It's delivered, or can't be any more |
| `run/owned-data/incoming/` | by others | — | It's whole, or 7 days |
| `run/owned-data/message-receipts/*.json` | one each | 256 KB | A year |
| `run/owned-data/outbox/*.json` | one each | 1 MB | It's delivered, or can't be any more |
| `run/owned-data/{submissions,accepted}/*.json` | one each | 1 MB | A year |
| `run/owned-data/{edit-snapshots,receipt-index-v1}/**` | one each | 64 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/owned-data/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/peers/*/library-v1.json` | whole | 4 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/peers/*/lists-v1.json` | whole | 16 MB | The computer is removed |
| `run/peers/*/pictures-v1/*/*` | one each | 51 MB | 128 pictures or 128 MB per computer, or the conversation or computer is removed |
| `run/peers/*/{models-v1,notices-v1,outputs-v1}.json` | whole | 2 MB | The computer is removed |
| `run/peers/*/archives-v1.json` | whole | 2 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/peers/*/{lists-deltas-v1,notices-changes-v1,agents-told}.jsonl` | by lines | 8 MB | It's folded into its file |
| `run/peers/*/archives-changes-v1.jsonl` | by lines | 1 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/peers/*/conversations/*.json` | one each | 4 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/peers/*/copies.db` | by rows | — | The computer is removed |
| `run/peers/*/copies.db.lock` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/library/peers/*.json` | one each | 4 MB | The computer is removed |
| `run/peers/*/reads/*.json` | one each | 4 MB | 100 newer ones are kept, or the computer is removed |
| `run/primary-bots/*.json` | one each | 4 KB | Never: it says which bots were a setup's first |
| `run/mac-asks/*.json` | one each | 4 KB | One per waiting conversation and permission until answered or stopped, and one decision per permission |
| `run/proposals/*.json` | one each | 1 MB | 3 days after it's answered |
| `run/undone/*.json` | one each | 1 MB | Its conversation is deleted |
| `run/waiting/*.json` | one each | 32 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/queue-removals/**` | one each | 64 KB | 60 days, once it's done |
| `run/release-leases/*` | one each | 4 KB | Nothing runs that version any more |
| `run/replies/*` | one each | 64 KB | It's read, and 60 days for what says it was answered |
| `run/route/*` | one each | 16 KB | Kuvo's folder: there's one |
| `run/setup.db` | by rows | — | The computer leaves the setup |
| `run/setup.head` | whole | 16 KB | Kuvo's folder: there's one |
| `run/setup-damaged-*/` | by others | — | Never: a setup that couldn't be read, set aside for its person |
| `run/setup-checkpoints/*.json` | one each | 4 MB | The setup it's of: one for each time another computer became the main one |
| `run/sign-in-returns/**` | one each | 64 KB | 30 minutes |
| `run/ssh-agents/**` | one each | 16 KB | Its agent ends |
| `run/ssh-for/**` | one each | 16 KB | Its agent ends |
| `run/vault-run/**` | one each | 4 MB | The command ends |
| `run/wipe-preparation/**` | one each | 256 KB | The removal is over |
| `run/work/background/*.json` | one each | 256 KB | Nothing runs for its session any more |
| `run/work/background.json` | whole | 1 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/work/work.db` | by rows | — | Kuvo's folder: there's one |
| `run/work/told.json` | whole | 1 MB | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/work/homes.json` | whole | 256 KB | Its conversation is deleted |
| `run/work/{asks,changes,oversight,pushed,stalls,started-elsewhere,stopped,unanswering,unread,wakes}.json` | whole | 256 KB | What it's about is over |
| `run/work/elsewhere/*.json` | one each | 256 KB | The computer is removed |
| `run/work/notes/**` | one each | 256 KB | Its conversation is deleted |
| `run/work/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/work-queue/queue.db` | by rows | — | Kuvo's folder: there's one |
| `run/work-queue/queue.kept` | whole | 4 KB | Kuvo's folder: there's one |
| `run/work-queue/files/` | by others | — | Its item is deleted |
| `run/work-queue/staging/` | by others | — | The change is made, or the next start |
| `run/work-queue/refused/*.json` | one each | 16 MB | The person has seen it |
| `run/work-queue/forward/*.json` | one each | 256 KB | It's answered |
| `run/work-queue/acted.json` | one each | 16 MB | Its time is over |
| `run/work-queue/moved.json` | one each | 64 KB | Kuvo's folder: there's one |
| `run/work-queue/copy/**` | one each | 4 MB | The computer is removed |
| `run/work-queue/.*` | one each | 4 KB | Empty or its holder's line; the lock itself stays |
| `run/agents/claude/**` | one each | 1 MB | Replaced by the next one |
| `run/agents/codex/**` | one each | 1 MB | Replaced by the next one |
| `run/agents/cursor/**` | one each | 1 MB | Replaced by the next one |
| `run/agents/grok/**` | one each | 1 MB | Replaced by the next one |
| `run/agents/commands/*` | one each | 64 KB | Replaced by the next one |
| `run/agents/hold/*.json` | one each | 64 KB | Its agent ends |
| `run/agents/*/*.json` | one each | 1 MB | Its agent ends |
| `run/agents/*/*.journal` | by lines | 64 MB | Its agent ends |
| `run/agents/hold/evidence/*` | one each | 64 MB | 7 days |
| `run/agents/hold/lifecycle.log` | by lines | 64 MB | Past 1 MB it starts again, once a day |
| `run/agents/hold/lifecycle.log.1` | by lines | 2 MB | The next one |
| `run/agents/hold/*` | one each | 64 KB | Its agent ends |
| `run/agents/opencode/` | by others | — | Its server ends |
| `run/agents/opencode-*/` | by others | — | Its server ends |
| `run/agents/program-cache/` | by others | — | It can be made again |
| `run/agents/programs/` | by others | — | The next version of the program |
| `run/agents/relay.json` | whole | 64 KB | Kuvo's folder: there's one |
| `run/agents/plan-refusals/*` | one each | 1 KB | The account can be used again |
| `run/agents/sequence` | one each | 1 KB | Kuvo's folder: there's one |
| `run/agents/skills/` | by others | — | The skill is removed |
| `run/agents/tmp/` | by others | — | 14 days |
| `run/agents/tool-results/**` | one each | 64 MB | 7 days |
| `run/agents/turn-ends` | by lines | 1 MB | Its oldest half goes |
| `run/{calls,tool-commands}/*.json` | one each | 1 MB | An earlier version's, for minutes: nothing reads it, and it stays as it is |
| `agents/usage/insights.sqlite` | by rows | — | An earlier version's, for minutes: nothing reads it, and it stays as it is |

## Tables

| Database | Table | What ends a row |
| --- | --- | --- |
| `agents/attachment-uses.sqlite` | `*` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `message` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `message_alias` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `message_alias_build` | The new list of aliases is whole, and takes its place |
| `agents/sessions/*/messages-v1.sqlite` | `message_alias_progress` | The new list of aliases is whole |
| `agents/sessions/*/messages-v1.sqlite` | `continuity_v1` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `insight_change` | Insights has read it |
| `agents/sessions/*/messages-v1.sqlite` | `insight_revision` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `undo_note` | Its message is taken back or its conversation deleted; one of a bot’s memory after 7 days, and one of files keeps only its time after 8 |
| `agents/sessions/*/messages-v1.sqlite` | `undo_memory_since` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `subagent` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `before_prompt` | Its conversation is deleted |
| `agents/sessions/*/messages-v1.sqlite` | `undo_unread` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `message` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `message_alias` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `message_alias_build` | The new list of aliases is whole, and takes its place |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `message_alias_progress` | The new list of aliases is whole |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `continuity_v1` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `insight_change` | Insights has read it |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `insight_revision` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `undo_note` | Its message is taken back or its conversation deleted; one of a bot’s memory after 7 days, and one of files keeps only its time after 8 |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `undo_memory_since` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `subagent` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `before_prompt` | Its conversation is deleted |
| `agents/sessions/*/.tmp*/messages-v1.sqlite` | `undo_unread` | Its conversation is deleted |
| `agents/usage/insights-2.sqlite` | `cursor_account` | 32 days |
| `agents/usage/insights-2.sqlite` | `cursor_day` | 32 days |
| `agents/usage/insights-2.sqlite` | `cursor_use` | 32 days |
| `agents/usage/insights-2.sqlite` | `engine_*` | 366 days, a single call 40 days |
| `agents/usage/insights-2.sqlite` | `event` | 366 days |
| `agents/usage/insights-2.sqlite` | `insight_*` | 366 days, including totals, per-key amounts and deletion marks |
| `agents/usage/insights-2.sqlite` | `native_*` | 366 days, a single call 40 days |
| `agents/usage/insights-2.sqlite` | `usage_priced` | 366 days |
| `agents/usage/insights-2.sqlite` | `state` | Its session is gone |
| `artifacts/artifacts.db` | `artifact` | 30 days after the file is gone, unless something still names it |
| `artifacts/artifacts.db` | `version` | Its file's row goes |
| `artifacts/artifacts.db` | `scope` | Its file's row goes |
| `artifacts/artifacts.db` | `*` | Its file's row goes |
| `artifacts/index-v1.sqlite` | `*` | An earlier version's: it's taken in, or removed once an update from it is over |
| `group_chats/group_chats-1.sqlite` | `chats` | The group chat is deleted |
| `group_chats/group_chats-1.sqlite` | `rows` | The group chat is deleted |
| `group_chats/group_chats-1.sqlite` | `mail` | It's delivered, or can't be any more |
| `wakes/wakes.db` | `place` | Its bot or conversation is deleted |
| `wakes/wakes.db` | `sent` | 30 days |
| `wakes/wakes.db` | `state` | Kuvo's folder: there's one |
| `wakes/wakes.db` | `undo` | 30 days |
| `wakes/wakes.db` | `wake` | It has rung, or its bot or conversation is deleted |
| `wakes/wakes.db` | `watch` | It's over, or its bot or conversation is deleted |
| `box/settings.db` | `setting` | The setting is taken back |
| `box/settings-*.db` | `setting` | The setting is taken back |
| `box/vault/vault.db` | `row` | The item is deleted, or the permission taken back |
| `box/vault/vault.db` | `part` | Kuvo's folder: there's one |
| `box/vault/vault.db` | `head` | Kuvo's folder: there's one |
| `box/vault/vault.db` | `pending` | The change is made |
| `box/vault/lists/*.db` | `*` | Its list is whole, or a newer one takes its place |
| `box/vault/rebuilding.db` | `*` | The rebuild is published |
| `data/opencode-migration/kept*.db` | `*` | Never: it's what today's database lacks |
| `search-index/conversations.sqlite` | `*` | Its conversation is deleted |
| `search-index/sandbox-*.sqlite` | `receipt` | Kuvo's folder: there's one |
| `search-index/sandbox-*.sqlite` | `*` | Its conversation is deleted |
| `run/lists/sessions-v2.sqlite` | `list` | Kuvo's folder: there's one |
| `run/lists/sessions-v2.sqlite` | `sessions` | Its conversation is deleted |
| `run/lists/sessions-v1.sqlite` | `rows` | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/lists/sessions-v1.sqlite` | `seed` | An earlier version's: it's taken in, or removed once an update from it is over |
| `run/messages/messages.db` | `message` | It's delivered, or can't be any more |
| `run/messages/messages.db` | `line` | Its conversation is deleted |
| `run/messages/messages.db` | `done` | 30 days |
| `run/messages/messages.db` | `state` | Kuvo's folder: there's one |
| `run/messages-mended/messages.db` | `*` | The next damaged one takes its place |
| `run/peers/*/copies.db` | `copy` | 64 newer conversations are kept, or the computer is removed |
| `run/peers/*/copies.db` | `line` | Its copy goes |
| `run/setup.db` | `field` | Kuvo's folder: there's one |
| `run/setup.db` | `shared` | Kuvo's folder: there's one |
| `run/setup.db` | `separated` | Kuvo's folder: there's one |
| `run/setup.db` | `state` | Kuvo's folder: there's one |
| `run/setup.db` | `choice` | Kuvo's folder: there's one |
| `run/setup.db` | `replica` | Kuvo's folder: there's one |
| `run/setup.db` | `outcome` | The setup's record no longer names it |
| `run/setup.db` | `edit` | The setup's choices no longer name it |
| `run/setup.db` | `leader` | The setup it's of: one for each time another computer became the main one |
| `run/setup.db` | `piece` | Nothing of the signed copy has it any more |
| `run/work/work.db` | `told` | Its conversation is deleted |
| `run/work/work.db` | `worktree` | No conversation goes on in it, and what was kept of it a week later |
| `run/work/work.db` | `taken` | One row a list |
| `run/work-queue/queue.db` | `item` | Its item is deleted, and 30 days |
| `run/work-queue/queue.db` | `note` | Its item is deleted, and 30 days |
| `run/work-queue/queue.db` | `event` | Its item is deleted, and 30 days |
| `run/work-queue/queue.db` | `mention` | Its item is deleted, and 30 days |
| `run/work-queue/queue.db` | `part` | Its item is deleted, and 30 days |
| `run/work-queue/queue.db` | `version` | Its item is deleted, and 30 days |
| `run/work-queue/queue.db` | `said` | Its item is deleted, and 30 days |
| `run/work-queue/queue.db` | `change` | Every computer has it |
| `run/work-queue/queue.db` | `fence` | It stays, a short line for each item that's gone for good: no backup may bring one back |
| `run/work-queue/queue.db` | `made` | 30 days |
| `run/work-queue/queue.db` | `receipt` | 30 days |
| `run/work-queue/queue.db` | `state` | Kuvo's folder: there's one |
| `run/work-queue/queue.db` | `step` | The newest 2,000 |
| `agents/usage/insights.sqlite` | `*` | An earlier version's, for minutes: nothing reads it, and it stays as it is |
