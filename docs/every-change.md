# Every change

What changed in Kuvo, one line a change, in more detail than anyone needs. The short story of each
release is in [CHANGELOG.md](../CHANGELOG.md). Add changes people would notice under Unreleased, in
plain words about what they'll see, as part of the change itself. A release renames Unreleased to its
version. Versions up to 0.7.2 have their lines in the changelog.

## Unreleased
- The ring beside the model’s name is now full where your conversation gets summarized, and moves as soon as you change that on Activity. With no limit set, it still shows the model’s whole window.
- The GitHub downloads now list each computer’s update archive once. Older versions still get their files from 0.8.0.
- For anonymous usage counts, Kuvo now estimates your country only from the computer that started your setup. Adding a server or sandbox no longer adds its location.
- When a session comes home, you can find its other commits on `kuvo/visit/` branches. If any stay behind, the session shows where to find them.
- If you staged a file on the other computer and changed it again, Kuvo keeps the staged version past the Undo week even when you already staged something at home.
- When you ask a bot to do something in the browser, its last page stays open for an hour. While the bot waits for your answer, all its pages stay open.
- A long OpenCode session can finish as soon as Kuvo saves its final answer and confirms it’s idle. Kuvo says separately when OpenCode hasn’t confirmed reading a message.
- A returning Mac can take over once its former main sandbox has been erased. A sandbox that can still come back gets a chance to hand over its changes.
- After the relay is restored from a backup, the main computer can lead again even when every computer remembers a later handover.
- An agent can take back a question or request it no longer needs, including one its subagent asked. The card disappears on your computers and the reason stays in the conversation.
- A long OpenCode session can finish as soon as Kuvo saves its final answer and confirms it’s idle. Kuvo checks later messages and resumed subagents before calling it finished, and says when OpenCode hasn’t confirmed reading a message.
- When a sign-in stops several bots on one computer, you get one notification for that account. Kuvo also keeps work waiting when Claude Code reports an expired login only in its final error.
- If the main computer stays offline after a relay restore, another computer can take over after giving it a minute to return.
- An agent’s first call to a connected service no longer fails when the service has been idle for a while.
- A separate question you ask while a bot waits for a session stays out of the session’s report.
- The Sessions card says “waiting for a command” while a session waits for its own background work. The bot that started it gets the answer after the follow-up, even across an update. A preview server can stay up without holding the answer. Tests that open temporary ports still count as work.
- A sandbox can still update after its disk removes the updater’s old file, and can sleep if both updaters lose contact with the release feed.
- When a sandbox’s disk moves open files, a single updater stays in charge and agents finish their turns before the switch.
- If you stage another change while Kuvo puts a worktree away, both staged versions survive a restart. A stopped move also leaves other worktrees available if you go back to 0.8.0.
- If Kuvo stops while putting away a worktree, it checks that your staged changes survived and keeps any later edits in a recovered folder beside the worktree. Reopening a missing worktree stops if a link would send its files elsewhere.
- Kuvo keeps unpublished worktree commits through Git cleanup, tells you when a new clone lacks a required commit and can reopen a missing folder during a merge or rebase without losing staged changes.
- Help points to Settings › Vault for saved sign-ins and names the Sign Out and Remove… menus in Marketplace.
- After seven days, Kuvo clears a retired project copy once it can verify the work made it home. Copies in use or with files left behind stay safe.
- Going back while waiting to join your computers withdraws the request and ends the other computer’s approval prompt.
- When you uncover Kuvo after several minutes, an open Marketplace service checks again instead of staying on Checking.
- When Git refuses an SSH key, bringing a project to another computer waits for access instead of failing with the last line of Git’s advice.
- Kuvo leaves the Git index untouched when checking files for changes.
- Add a Computer now points to Join It on first launch and Join Your Computers… in Settings.
- Opening a session no longer fails when another part of Kuvo lets go of it at that very moment.
- If Kuvo stops just after a project arrives from another computer, it can resume with the files already there, even if the original has changed.
- Starting another session in a project while its computer is away keeps showing which computer Kuvo is waiting for. The copy can finish even if cleanup is running when the computer returns.
- Once a project arrives from another computer, you can start a separate worktree there. Kuvo keeps its branch when the session ends.
- When a sandbox plan ends, asking an agent to list its models or projects reports that the plan ended.
- Work licences can go on sale while rentals are paused for low funds. Switching payment modes keeps test purchases separate and lets the owner keep the same rented computers on grants.
- A session or bot can stop a background command it started, including its children, and hears once that it stopped.
- When an agent in another conversation uses the browser, your page stays in view and your clicks and typing stay on it.
- A page you’re viewing stays open when a bot finishes. If the page disappears, you can reload it from the panel.
- Pictures in a chat on another computer now load at chat size. Opening the chat again or scrolling back reuses unchanged pictures, even after restarting Kuvo.
- The browser keeps your tab, its address and your input together while agents work in other conversations, even when you’re viewing another computer’s browser.
- An agent can keep working in the page you’re sharing even when another panel comes to the front. Pages you’re viewing stay open when the bot finishes, and you can reload a lost page from the panel.
- Zooming the panel’s browser now scales the whole page and keeps clicks aligned with the pointer, even on another computer.
- Paying for a sandbox takes your email address off the sandbox waitlist and cancels any offer still waiting to go out.
- Background commands an agent starts together can wake it once with all their results. A failure wakes it right away, and a long-running command can hold the others’ results for at most three minutes.
- A sandbox can join through a main computer still on an older version. You can use your account while that computer answers.
- A sandbox that started on an older image can finish joining even if its last setup message went missing and its provider reported a failure.
- If you buy several sandboxes together and remove the computer that was setting them up, the rest can still join.
- On older versions, a failed sandbox installation can try again without blocking Add a Computer.
- Your account can move again if a computer goes offline halfway through receiving a sandbox purchase. If you remove that computer, the purchase follows your account.
- A sandbox you buy still arrives if you change your main computer during checkout or while the sandbox is joining. If its first machine fails before joining, the replacement can join without waiting a day.
- Paging through a long list of outputs is faster, including when the files are on another computer.
- If Kuvo can’t recover part of a Codex reply, the chat explains what’s missing even if Codex printed another message afterward.

## 0.8.0
- Zooming a page just as it opens in the side panel now keeps the zoom you chose.
- A page too wide for the side panel's browser is made smaller until it fits, and you can zoom any page with ⌘+, ⌘− and ⌘0 or the percentage beside its address. Kuvo remembers the zoom you choose for each site on that computer. Pages in the panel are also drawn sharper.
- Expand Panel, beside the side panel's × (⌥⌘Return), gives the panel the whole window and brings it back to the width it had. While the session is covered, a dot on the button says it has a new reply or is waiting on you.
- Right-click a tab in the side panel for Close, Close Others and Close All.
- Find in a session also finds what a command printed when that comes in while Find is open.
- In the sidebar, choose Mark Project as Read for one project or Mark Everything as Read across your computers. The Chats menu also offers Mark Everything as Read.
- When you delete a group chat, sessions started for it appear with the chat’s name, like “Astra · Website launch”. Sessions you renamed or invited keep their titles.
- In a session, each step the agent takes shows where it happened, between the words it wrote before and after it, while it works, once it’s done and in older sessions. There’s no “11 steps” line to open anymore. Bots’ chats stay as they were.
- Taking a session to a computer that just restarted waits for it to be ready to receive the project. If it disconnects during the check, Kuvo tells you right away and the session stays here.
- Kuvo suggests what you might ask next even after the agent has fully answered your request.
- Swiping sideways on a trackpad over code, a table, a command's output or a diff no longer moves the chat up and down with it, and scrolling the chat no longer nudges them sideways.
- A session that moved without trouble no longer says its original still has to be cleaned up.
- When a session comes home, the other computer keeps its project copy if another branch has commits of its own or a worktree still needs it.
- When a session comes home, the other computer keeps its project copy if a worktree still needs it or it holds commits found nowhere else, including stashes and commits saved only by a tag.
- A card about taking another session to a computer names that session.
- Kuvo can start again after a power cut even when another program gets the process number Kuvo had before.
- When you move a project session, it appears once in its home project with the right session count on every computer. The move no longer adds an empty project on the other computer.
- A notification can travel with a session or agent update and still arrive if the computer can’t save that update.
- Kuvo uses less processor time when another computer is busy.
- An idle sandbox can go to sleep even after its disk moves the files Kuvo’s updater has open.
- Opening a bot’s Work tab gets its open item count without loading every item in its queue.
- A chat on another computer reads just the Work Queue items its messages name. Mentioning them again within a minute uses the same reading.
- Leaving a sandbox’s Settings open lets it sleep at the usual time. Changing a setting starts the idle time over.
- While another computer is away, Storage keeps showing the last complete reading if the next one was still measuring files or putting away worktrees.
- If a session changes while Delete is open, Kuvo tells you what changed when it can and asks again before deleting.
- You can still delete a session if Edit and Resend failed and Kuvo couldn’t undo the edit.
- Insights waits for a busy index before it counts conversations, so a brief overlap no longer interrupts the scan.
- Insights waits for a busy index before it counts conversations, so a brief overlap no longer interrupts the scan.
- Messages waiting for sign-in go one at a time. If the agent rejects the first sign-in, the next message stays queued until you’re signed in again.
- A sleeping sandbox’s bots keep their color and say “Asleep” while Kuvo updates.
- A sandbox’s page in Settings keeps the same shape while it sleeps, wakes, updates or can’t be woken. One line under its name says how it is, and only what changed is filled in. What Kuvo knows without it, like whether your other computers can start work there, can be changed meanwhile.
- Opening a sleeping sandbox’s page in Settings no longer wakes it. The page shows what the sandbox last said, also after Kuvo restarts or updates. A tab that was never read has a Wake button instead.
- A sandbox’s page no longer says it has an older Kuvo while it sleeps, wakes or updates by itself, only when its update failed or needs you.
- The line under a chat has a new look: a few calm words with a soft light over them, closer to the last message. Point at it to see why the agent works and for how long.
- In a group chat the line says who works: “Ren is reading files”, or “Ren and Wren are working” with their faces.
- A bot can be a ball of yarn too, wound of thick twisted strands. Pick it under the avatar’s pencil on the bot’s page, or by clicking the face in New Bot. A computer with an earlier version shows such a bot flat.
- A bot's face in its chat acts what happens: it nods as your message lands, tilts its head when it needs you, shakes it when several steps in a row fail, smiles when it's done and listens as you write. Point at it and it looks back. With Reduce Motion it stays still.
- In the sidebar a bot's face acts each of these once: a tilt when it needs you, a smile when it's done, a hop with a full turn after more than five minutes, a worried look after an error until you've seen it.
- Bots' faces in the sidebar take much less processor time: as one blinks or glances only the faces are drawn again, not the whole window. They look and move as before.
- In a group chat the others look at whoever writes, and a new member peeks in.
- The line under a chat always says what the agent does now, never what it did. It changes calmly: words stay 2 seconds or longer, and quick steps no longer flash by.
- Commands with several parts, loops or conditions say what they do (“Running the tests”) instead of “Running a command” or “Running several commands”. A name that’s better not shown is left out (“Reading a file”), and nothing of a command with a key or password in it is ever shown.
- A permission says “Needs your OK” in the line under a chat, a question still “Needs your answer”. Steps that fail no longer show there.
- The plan ring keeps Codex’s latest usage reading even when a reply finishes while account details are loading.
- Standby headings in conversations and side panels now use the same capitals as other headings.
- Suggested replies take timing into account so you’re less likely to be prompted to ask for a result the agent just promised.
- You can send another message to a Codex subagent that accepts direct messages, even after a restart.
- If you use Send Now or Steer to restart a session with the very message you stopped, the rest of the queue follows and the next usage limit is respected.
- Stop reaches a running session even when its agent is slow to take a message. If that message starts a turn later, Kuvo stops it too unless you’ve resumed or written again.
- If you stop a session just as its usage limit resets, messages still waiting stay put until you resume it.
- After a reconnect, OpenCode restores missing reply text and permission requests from subagents.
- Stop can interrupt a long OpenCode history check. If Kuvo can’t confirm that a subagent stopped, it tells you within three minutes.
- OpenCode keeps the last words of a long reply when a child finishes or the connection drops.
- A busy OpenCode subagent can work as long as it needs. An earlier reply finishing can no longer hide a later failure.
- Kuvo checks that OpenCode has finished the latest message. If it can’t tell after three minutes, it says so and lets you send another message.
- Stopping one conversation or opening another no longer sends a subagent’s reply to the wrong conversation or hides its permission request.
- Signing in to Codex no longer holds up other conversations while the list of models loads.
- After a restart, a subagent can no longer stall a different conversation or send it a reply while its own conversation is being cancelled.
- You can archive or delete a conversation even if Kuvo can’t recover a message edit after a restart.
- If Kuvo can’t reopen a conversation after a restart, it tells you after three minutes. You can still archive or delete it.
- After an update from beta 105 or 106, a Codex message that never started stops showing as working.
- After a restart, Kuvo keeps each conversation’s questions and replies in order, even when another conversation takes longer to open.

- Pressing “Job changed” in a bot’s chat always shows what that change did, also when the job was changed again since or the change was undone. The line at the top says so.
- A bot’s scheduled jobs resume even if the computer that edited the bot goes offline.
- A sandbox remembers when to wake for later jobs while it checks for bot edits.
- If a sandbox wakes while a message is waiting for another try, Kuvo sends it as soon as the sandbox answers.
- Keeping plan limits open uses less data while other computers are offline. They get the latest readings when they return.
- Messages for a computer that went offline wait here and go in order when it comes back, saving data while it’s away.
- After a disconnect, Kuvo checks whether a sleeping sandbox received a message before asking it to start again. Messages stay in order even if the first one takes a long time to confirm.
- If an agent’s message may have arrived, Kuvo says it couldn’t confirm delivery. It asks the recipient for the receipt when it reconnects.
- A computer that stops answering checks for bot edits no longer stalls all scheduled bots or keeps a sandbox running.

- A sleeping sandbox shares one start across waiting messages, even after a restart or clock change. Large messages wait for a connection before asking it to wake.
- Messages to the same conversation keep their order. If one still hasn’t arrived after 24 hours, its sender hears why.
- A slow check for bot edits no longer holds up scheduled work in other conversations.

- Messages waiting for a sleeping sandbox use less data. Kuvo sends each message once while the relay holds it.

- After a restart you can still answer Delete and Change Job for a bot on a sleeping sandbox. Only accepting the change wakes it.
- Long pastes, attachments and messages sent offline reach a sleeping sandbox even after a failed start or a restart. Messages from one agent to another keep their order during retries.
- Looking for the session that asked a question leaves sleeping sandboxes asleep.

- After an update, Kuvo remembers which step to retry and where the agent switched models.
- Moving a session no longer stalls when a tool finishes just as Kuvo starts waiting for it.
- If you steer an agent just before a move, messages it hasn’t read yet follow it to the other computer in order.
- Before switching computers, Kuvo checks that files you deleted during a Git project move are gone from the new copy too.
- A move keeps messages and background results that arrive as a turn ends. If the move stops, they continue on the original computer.
- You can move a Git project even when the other computer ignores some of its files or uses different line endings.
- A move keeps queued messages in order while the other computer wakes and the files copy. An interrupted job continues before those messages, even after a restart.
- Kuvo takes along edits saved while a move is sending and checks the received project and bot files before switching computers.
- If you edit the original copy of a bot’s folder after a move, Kuvo keeps those edits in the trash when the bot moves back.
- Trying a move again starts a fresh attempt. Local settings go only with the files you chose for that attempt.
- Previewing a chat or bot move leaves its sandbox asleep.
- You can still move chats and bots between computers while an older version of Kuvo updates.
- You can choose whether to take a bot’s sessions along before its sandbox wakes. During the move, Kuvo shows which session is moving, for example “Website header”, 2 of 3.
- When you ask a bot to move, you can take the sessions it started on that computer too. Kuvo counts the sessions that can go, explains why others must stay and moves the bot last.
- Ask an agent to move a chat, bot or project session to another computer and keep working there. In Full Access a move you ask for can go straight ahead. Kuvo still asks before including local settings or other project sessions.
- You can move a bot or session and remove a project while its sandbox is on standby. You can cancel a question or mark conversations read without waking it. Insights includes the last usage the sandbox sent before sleeping.
- A delayed read mark no longer holds up work on a sandbox.
- When a sandbox’s plan ends, its page shows the bots asleep on it and until when everything is kept, with one button to bring it all back at its price. Exporting your files is right under it.
- Over a chat with a bot on a sandbox whose plan ended, Resubscribe is the main button. If its last payment failed, you can pay it from there.
- Kuvo Account lists a sandbox whose plan ended and until when it’s kept.
- The mails about an ended sandbox say that everything on it is kept, for how many days, and that resubscribing brings it back as it was.
- When a session’s turn fails, a long reason wraps inside the chat instead of running past both edges, and you can select and copy it.
- Plan usage keeps updating on every computer when the provider moves a reset time slightly earlier or later.

- Ask any bot or session to change a bot’s color, shape, face or material. You can undo the whole look in the chat.

- New bots learn their job from what you want them to keep doing. You can give a bot a single task without making it its job, and undo a job change right in the chat.
- Bots can be black or white: pick either beside graphite, in flat colour or any material. A computer that hasn’t been updated yet shows the bot in graphite and keeps its colour.

- Your computers check for changes to sandbox plans without asking each other for the whole list every few seconds.
- Paid sandboxes stay listed through a temporary outage after restarting. Opening Plans checks current prices and which upgrades are available.
- Signing in on another computer keeps your sandboxes listed even if the old computer replies late. An interrupted plan check retries on the next request.
- Kuvo no longer asks you to sign in again while the computer with your account is reconnecting or slow to reply.
- When the computer with your account is switched off, Kuvo offers Sign In as soon as it confirms that computer is away.
- After an update, Kuvo keeps track of prompts and Claude Code task results sent to an older running agent, and keeps a subagent’s reply when its conversation takes longer to reopen.

- Development builds stay disconnected from Kuvo’s public services unless you name the services to use.
- Opening the list of computers a bot can move to no longer says this computer is offline when the bot finishes saving a file.
- When the main computer updates first, the others hear about changes to app access as soon as it starts up again.
- When you open a project through a folder link, Kuvo finds Claude Code’s conversation titles, transcripts and project memory in the same place as Claude Code.
- When a coding agent doesn’t say its version because the computer is busy, Kuvo asks again after a minute instead of four hours, so its update shows up sooner.
- A message you send just after a turn fails can start the next turn without waiting for you to resume the queue.
- Kuvo passes a prompt and its turn number to the agent process together, so a crash between them can’t leave a turn marked as working.
- Kuvo checks whether the agent read a message sent as a turn ended. An unconfirmed answer to a question offers only the option to send it again.
- If Kuvo can’t read a queued conversation’s agent record at startup, it tries again on its own.
- Kuvo saves a subagent’s final reply even when its conversation is busy. A damaged copy no longer blocks later turns.
- Redo keeps track of your files if Kuvo stops before a conversation finishes moving to a project, even if you go back to the previous version.

- Saved worktrees expire on schedule after you delete the project or its Git repository. Kuvo waits if the drive is unavailable.
- If Claude Code, Codex or Antigravity can’t remove a transcript when you delete a conversation, Kuvo tries again after a restart and every six hours for up to 30 days.
- Files named in a bot’s memory stay available after the conversation is deleted, including notes with a time like 10:30 in the name and notes in the Trash.
- Older undone commits come back even after a long worktree history and Git cleanup.
- If a worktree’s folder disappears, Kuvo brings back what was staged. After an interrupted restore, Kuvo keeps edits in the prepared folder and frees the branch for the next try.
- Kuvo keeps a worktree’s changes in its own folder without copying the project’s history. Storage subtracts what Kuvo kept from the space freed.
- Searching Settings says when a computer is offline, on standby or needs an update, instead of that it didn’t answer.
- Sign in to an agent right in the model picker. Agents not signed in on that computer stand dimmed below a line, and picking one shows Sign In above its models. The picker stays open, and the agent moves up once you’re signed in. A plan bought from a provider asks for its key at once there, at the message box and in Settings.
- After you pay for a sandbox, “Payment received” stays until the sandbox is in your list, then its page opens. Sandboxes getting ready have the names they’ll keep, and each is listed once while it joins. When you switch to a plan without the work licence, Kuvo says when the licence ends.
- After your first purchase, Kuvo asks once how you heard about it, in a small card in the window’s corner. Answering is optional, only totals are counted, and closing it or leaving it alone sends nothing.
- After you buy the work licence, Kuvo Account opens and shows it.
- When a sandbox’s plan has ended, its page shows only the plan, with Export Data and Resubscribe. Until your files are ready to export, it says they’re being saved.
- On a new computer’s page, the agents you use on your other computers show by themselves as soon as it hears of them.
- When a coding agent corrects its usage log, an old copy from another computer can no longer bring a removed call back on the original computer.

- Bots with nothing to do use less of the processor and battery: they stand still while Kuvo is behind another window or they’re scrolled out of sight. They blink and look around as before when you can see them.
- After paying, the browser page fits whatever you bought. It no longer tells someone who bought only a work licence that a sandbox is getting ready.
- Export an ended sandbox to any of your own computers while the computer holding your Kuvo Account is online.
- After you switch to another Kuvo Account, the plans of the one before never show under the new email. If the new account’s plans can’t be read, Kuvo says so, with Try Again.
- An ended sandbox keeps its name and plan card while Kuvo saves its files.
- Subscription emails say how to get your files back after a sandbox plan ends.
- If you turn off a skill and then delete it, you can undo both changes in reverse order.
- When a computer goes offline, cards wait for it to come back before offering to create or delete a bot there or change its job.
- Branching a conversation while Kuvo starts no longer leaves unrelated attachments behind when a save takes time.
- You can cancel one sandbox bought with others and keep the rest renewing together.
- A sandbox’s page says when its plan changes and whether the included work licence ends then. It mentions monthly or yearly billing only when that changes too.
- Memories brought over from Grok Bot or OpenBot now share one list. Bringing a bot over again keeps your notes and adds only missing memories.
- On Windows, Kuvo and its agents can work with long paths in Git worktrees. On every system, Kuvo explains why Git couldn’t create a worktree when a session fails to start.
- Agents can use the project names Kuvo lists, including names taken from folders. When two projects share a name, Kuvo asks for the full folder path.
- When an agent asks to start a session in a bot’s private folder, Kuvo explains how to choose another folder instead of silently starting in Chats.
- On a new sandbox or computer, Overview offers your plans to sign in to as soon as Kuvo confirms no agent is signed in.
- The owner can test sandbox purchases even when the provider balance covers less than a week of use.
- Before you sign in to an agent, the model picker keeps the order from your other computer and leaves hidden and retiring models out of new conversations.
- If Kuvo restarts while combining files after a session comes home, Try Again starts a fresh attempt.
- In Full Access, ask for a bot or a team, a new job, a skill or a reversible setting or switch. You can ask for a bot or a new job on another of your computers too. Kuvo waits for that computer to confirm the change. When Kuvo can verify your request and undo the change, you see a line with **Undo** in the chat. After reading the web or a connected service, Kuvo still asks before saving instructions, skills or new bot jobs. Raising or removing a usage cap always asks.

- When a session comes home, it brings untracked files Git lists even in folders like build and dist. Deleting the session away from home warns about new files Git ignores outside generated folders.
- On Windows, Kuvo no longer counts the previous version closing during an update as a failure of the new version.
- Long conversations with many subagents save only the child sessions that changed.
- A removed computer can join again with a code while keeping unsent bot edits stopped for you to check. Kuvo sets aside any it can’t verify.
- When a bot’s new permission prevents replacing a key, the typed key stays separate on that computer and you can edit or remove the original.
- If a computer’s Vault is damaged, Settings › Vault says so and offers **Rebuild…**. Before you confirm, it says how many items come back from your other computers and how many stay unavailable. It sets the damaged file aside and recovers matching passwords even on a single computer. On another computer, it names the one to open Kuvo on.
- If your only computer loses its Work Queue, the page offers **Start Empty…** and asks before it makes a new, empty list.
- A new Work Queue item, comment or reply waits for a picture you’re still pasting, so it’s never sent without it. If the picture can’t be added, your text stays and Kuvo says so.
- Before you confirm a Vault rebuild, Kuvo counts the items it can’t reopen here. It sets the damaged file aside and recovers matching passwords even on a single computer.
- If your only computer loses its Work Queue, Kuvo can start an empty one after you confirm.
- A paused group chat remembers that you took a task back, even after 50 more edits.
- After a failed update, Kuvo brings over the settings you changed in 0.7.2, including any new rules that deny access. An unreadable settings file no longer blocks the update.
- A computer that missed you turning usage sharing off and back on discards what it recorded while away.
- A Vault permission that was waiting for an answer no longer gives an agent access to a replacement item. Changes that only reduce access still apply after an edit.
- Kuvo stops sending the same settings change every five seconds while the main computer sleeps.
- When a bot works by itself, a small line at the end of its chat says why and what it’s doing, like “Working for Neon · Reading the build”. Its row in the sidebar says why too, until its last message is back.
- Settings you change while the main computer is offline no longer need another change to reach it when it comes back.
- Restarting Kuvo no longer assigns a model to a bot that had none unless it was waiting for its first sign-in.
- The Work Queue no longer checks all its items every time a conversation title changes.
- Changing a conversation title takes less processor time while Kuvo shows your conversations and what’s waiting for you.
- With thousands of conversations, Kuvo uses less processor time to keep an older computer’s list up to date.
- When an update check finishes, Kuvo no longer briefly shows the previous check’s result.
- Find in a chat stays where it is while you type, as long as the match is in view. A match elsewhere shows at once, without the chat jumping to another place first, and stays in view while the agent writes on. Escape takes you back to where you were, also from a very long message.
- What you ask of a sleeping sandbox works, as if it were awake: move a bot or session off it, remove a project, archive or delete a session, open a file, start a terminal. It wakes only once you confirm: the button says “Waking Sandbox…”, and Kuvo goes on by itself. If the sandbox then has something to add, such as changes that would be lost, Kuvo asks once more. If it can’t be woken, Kuvo says so and offers Try Again. Opening the app, a page, a menu or a question never wakes it, and neither does Mark Everything as Read: its conversations count as read here at once, and the sandbox hears of it the next time it’s awake. Its group chats stay unread. Only a list of models Kuvo never read from it wakes it when opened. Insights keeps the last usage the sandbox sent before it slept.
- Opening a conversation or a bot’s chat that this computer has never read wakes its sandbox once and shows it by itself, also right after Kuvo starts. Changing a bot’s name, avatar, job line or personality never wakes it, even in the moment it falls asleep: the change arrives when it’s next awake. Its avatar and personality can now be picked while it sleeps. The bot’s page no longer says that saving a change wakes it.
- A terminal, file or anything else you open beside the chat while its sandbox wakes says so once, waits and opens by itself, instead of showing an error. It’s an error only if the sandbox couldn’t be woken, with Try Again. What was open there last time waits for Open, so starting Kuvo doesn’t wake a sandbox.
- Kuvo shows a sandbox with a cloud everywhere you pick a computer, also in “Runs on”.
- When only some of a bot’s sessions can move with it, the tick in Move to… says how many go, like “Also take 2 of its 3 sessions”, and which stay and why. A move that failed names what couldn’t be moved.
- Search finds conversations on a sleeping sandbox without waking it. If Search can’t check one conversation, it still shows matches from the others. Opening a result wakes the sandbox.

- When you bring bots over, each asks only for its own and shared keys. Daily schedules on the hour come over, and Kuvo tells you if a time zone would change a routine.
- Bringing a bot over again picks up schedule changes without duplicating wake-ups or undoing your edits.
- The Grok Bot export instructions now include daily, weekday and weekly routines and simple cron schedules.
- Sign In tells you when it will install the agent on that computer first.
- If your computer interrupted a check for an installed agent, Kuvo checks again when you send a message.
- After a restart, a provider set up in OpenCode’s settings can take messages without asking you to sign in again. If a model is gone, Kuvo asks you to choose another.
- A computer that reconnects while the Library is changing can catch up without downloading the whole list again.
- Kuvo uses fewer messages to keep the Work Queue up to date across computers while agents work.
- Keeping Insights open uses less data when another computer records new calls.
- When you move work between computers, the others use less data to follow its progress.
- Taking a message back on another computer clears it from the open chat. A slow Activity card no longer holds up new replies when you come back.
- When you bring Kuvo back to the front, the chat and Activity catch up together. Waiting messages stay in place until they’re delivered or removed.
- Choose another computer in Runs on to take a running session and its project there. Choose the original computer to bring the changes home, with Undo.
- Search and + on top of the sidebar are larger, on a soft fill instead of an outline, and the magnifying glass is redrawn everywhere.
- The bots and group chats pinned on top of the sidebar are larger and share its width evenly. A selected or pointed-at one has the same edges as a row in the list under it, and room around its face and name.
- The update card says what’s happening with this app’s own update as it goes: whether it’s being made ready, needs a restart or couldn’t update, and why. Restart to Update is in the card too, and Settings says it in the same words.
- A bot can be made of plush, be a sticker or be a small display (Matrix), with the color, shape and face it has. Pick it under the avatar’s pencil on the bot’s page, or by clicking the face in New Bot. Every bot stays flat until you do.
- When a project comes home, Kuvo leaves moved or newly ignored local files alone. You can keep chatting and bring more changes home while a file waits for Try Again.
- While files wait to be combined, Kuvo shows the file count above the message box and keeps the instructions to the agent out of your chat.
- When the same lines change on both computers, your agent combines them in a separate folder. If you edit a file while the agent works, Kuvo keeps your edit and offers Try Again. You can undo the combined changes.

- A bot can move from Linux even when its workspace contains a file with gaps between writes.
- A new project copy waits for the other computer to finish starting before it can use an older copy’s settings. Stop keeps a finished download ready for Try Again.
- If some changes have already come home, you can undo them while the rest wait. A damaged return leaves other sessions free to bring their changes home.

- Moving a session checks that the folder is still the one you chose. If a new project copy stops, the first message waits for the files before it runs.

- When a project comes home in stages, each session brings only the changes since the last return. If the original disk is missing, you can use a separate folder.
- If Kuvo can’t check an agent’s sign-in, it sends your message to the chosen agent. If the agent asks you to sign in, later messages wait for you.

- Moving a conversation waits for messages already being saved. If Kuvo can’t read a waiting message, it names the conversation and asks you to check its queue.

- Keeping a large Work Queue open takes less memory, especially with several windows.

- Kuvo uses less memory as it brings older conversations up to date in the background.
- When you rename an account on another computer, Accounts shows the new name before confirming the change or tells you it couldn’t confirm it.

- When sandbox sales reopen, a canceled order runs through its paid end date. A refunded or charged-back payment no longer starts a sandbox.
- Sandbox exports keep links within your home folder working after extraction. Pipes and links outside that folder appear in the archive’s note without a missing-file warning.
- If an approval for a session on another computer expires while Kuvo is closed, the agent hears about it when Kuvo reopens.
- The card for a bot’s new job says which text is the new job and which is the one it replaces, and a skill’s card says where its instructions start.
- Sandbox exports now restore databases and disk images with empty regions. If one file is missing from a complete snapshot, the archive names it and keeps the other files.
- If a sandbox deletion request never reached the provider, a paid renewal keeps the same computer and files once Kuvo confirms the disk is still there.

- An early payment failure no longer cuts short a paid sandbox month. Scheduling cancellation can’t turn a failed renewal into another paid month.
- The three export days start when the stopped disk has a usable file list. A payment still being checked keeps the disk safe.
- If a sandbox couldn’t be made, Kuvo keeps looking for the charge to refund even when only a declined attempt appears.

- Export Data lists a hard link as skipped if its target disagrees with the final file list.

- A late renewal can keep the same sandbox even if its confirmation arrives after the deadline. Kuvo checks payment again before deleting the disk and gives you three full export days once the plan has ended and the sandbox has stopped.
- A failed renewal can’t extend paid time. Once paid time runs out, the sandbox shows Paused until payment is confirmed.

- Export Data recovers hard links even after the original was removed. It lists individual files it skipped and refuses ambiguous versions or a mismatched file list.

- Kuvo checks the final write and file size before keeping a local sandbox export.

- A temporary “not found” answer no longer makes a sandbox disappear during export.

- A sandbox that failed to start can no longer join your setup while it’s being removed.

- If the first payment list is empty after a sandbox fails to start, Kuvo keeps checking for a charge to refund.

- Export Data waits for a newly stopped sandbox’s file list and refuses a link to an older copy.

- Canceling an export while it finishes saving keeps the previous file intact.

- Agent messages, session queue changes and requests for models, projects or a conversation now wake a sandbox from standby. Browsing the list of agents leaves it asleep and shows when it last answered.
- A failed sandbox export keeps the file you previously saved there. Kuvo confirms the new archive only after it is in place.
- Export Data saves your sandbox home as one ordinary tar archive. It includes the last version of each file and leaves out deleted files. Kuvo checks available space, retries interrupted downloads and stops if it cannot verify the files.
- Sandbox exports now include the information needed to open files inherited from the original image and identify which files remain.
- Kuvo keeps checking a sandbox whose creation was interrupted if its provider returns an incomplete list.
- An older Kuvo that cannot open a sealed sandbox export is refused the download so it cannot report unreadable files as verified.
- Paying again while a sandbox stops now waits for its files to finish saving before work can resume.
- Time spent retrying a payment no longer uses up the three days to export your sandbox.
- If new sandboxes keep disappearing before joining, Kuvo stops after three attempts and starts the same refund process as for other setup failures.
- A sandbox can wake again if the account service restarted just as it was going to sleep.
- Kuvo no longer says a sandbox was paid for while its first payment is still being retried.
- A provider reply about a different sandbox can no longer take away access to your files.
- A new sandbox that stopped while your main computer was away wakes to finish joining when the invitation arrives.
- Kuvo keeps checking that a sandbox is gone after its provider accepts a deletion request, even if the account service restarts.
- A late payment confirmation no longer starts a countdown to delete a renewing sandbox. Kuvo checks for the renewal as soon as its paid period ends.
- If an agent keeps rejecting your sign-in, Kuvo tries once when the login refreshes. The rest of your messages wait for you to sign in, change accounts or press Resume.

- Cancelling a sign-in or restarting Kuvo keeps your original account choice. When you finish signing in, an interrupted conversation continues once, even if you used an earlier version in between.

- A move keeps both computers awake while copying and can continue after Kuvo restarts on the computer it left.

- When a session can’t move to another computer, Kuvo tells you why instead of saying it’s gone.

- When a bot or session asks for approval, the card shows its reason in its own words. They can now give one for a project, a limit reset, a job change, a sign-in or a problem report too.
- A conversation says which computer it runs on, under its message box. A chat moves to another of your computers from there.
- Moving a bot or session that’s on another computer works as soon as its conversation opens. Before, right after Kuvo started, the menu could say that computer couldn’t be reached.
- Kuvo remembers which project folders and Chats you folded in the sidebar on this computer, even after a restart.
- A new session shows the chosen provider’s mark while it works. If the mark isn’t known yet, its space stays empty so a bot’s face never flashes there.
- A bot’s face now sits beside its first line. The time appears under the message with Copy and Quote. The buttons no longer overlap message bubbles.
- Long names now fit inside buttons. Point at a shortened browser tab title to see it in full. Tabs without a preview show the address and the site’s saved icon when available.
- After Kuvo restarts or updates, an agent can keep using the Work Queue and its other tools, even in a conversation that was idle during the update.

- Signing out in Accounts waits for the computer with the account to finish checking it. If it’s already signed out, the row goes away without an error.
- A session asks the agent that started it again before it asks you. Agents can answer a single question without copying an ID and use short IDs when there are several.

- The menu beside Send is gone. If you use ⌘Return to send, ⇧⌘Return queues a message for after this run (Ctrl+Shift+Enter on Windows and Linux).
- Long conversations use less memory while you read them and while a reply streams in.
- Kuvo uses less memory when it opens a Work Queue with a long history.

- Suggested messages can be as long as needed. The preview stays within two lines so the conversation stays still. Tab fills in the whole message.
- On a new computer, Insights shows totals and rankings from your other computers without waiting for every call to copy. It says when figures are partial.

- Removing Kuvo works again on a Mac where it stopped at “Operation not permitted”. If a removal can’t go on, Kuvo says in plain words what stays, starts again, and goes on from there when you choose Remove again.
- A conversation stays still when Copy and Quote appear or disappear, even with a suggestion that wraps across several lines.
- While Kuvo updates, your computers keep their places and last known versions, pinned bots stay put and a conversation says once when its computer is switching.
- On a Windows computer, a chat in a project no longer says "Couldn't check this project". Outputs of a project and Mark Project as Read work there too. Settings also finds an MCP server's program there when its command is a full path.
- An agent’s first message can get through while a computer starts or wakes up. Kuvo reconnects its tools as the disk becomes ready and no longer rereads whole programs in the background.
- Opening the model picker during a background check no longer starts Codex twice to read its version.
- In the terminal, Option on Mac and AltGr on Windows now type symbols such as `~` on a Turkish keyboard and `@` on a German one.
- Your computers ask each other for usage history when you look at it. Closing Insights stops the next page from loading until you look again.
- Closing Insights stops fast updates. Your computers still save each other’s new usage once a day in case you lose a computer or a rental ends.

- Back brings you to your place in a chat with the same steps expanded. Kuvo keeps fewer unused editors in memory and keeps your drafts.
- The sidebar shares conversation details Kuvo already has, so keeping many conversations takes less memory.

- Reading a conversation on another computer uses less data. A command sends its output while you have its step open and stops when you close it.

- Changing the main computer no longer sends Work Queue files it already has or files on finished items it hasn't asked for.

- A busy main computer remembers which Work Queue edits it refused until the requests expire or Kuvo restarts. A late copy of a request gets the same answer.

- Stop and Resume keep your model or plan choice. Messages stay in order when you edit one while a usage limit resets. Kuvo tells you if you need to finish a sign-in or update the other computer before moving a conversation.
- A conversation and its side chats keep their own accounts when they move. A sign-in or plan change keeps waiting messages in order through restarts and edits.
- You can move a conversation to a computer that needs a sign-in. A bot tells you once when a wake-up or another bot’s message has to wait. Repeated wake-ups keep just the latest one.
- A new computer shows the accounts you use elsewhere. Its page can tell you when an agent needs a sign-in even while OpenCode is idle.
- New bots and sessions can wait for their first sign-in. The model picker shows models you use on other computers and only starts on a free model you chose.
- When an agent isn’t signed in, a bar at the message box says so and signs it in right there. **Another Plan** shows every plan for that computer, in new bots, new sessions and conversations alike.
- **Add Account…** in Accounts, a new computer’s page and the empty usage ring open the same list of plans as the first minutes. **Sign In** on a signed-out plan in the usage card goes to that account.
- A group chat’s line about a missing sign-in opens the bot that needs it.
- A “Not done” line in Accounts goes away once that account has changed.
- Messages wait in the conversation when its agent needs a sign-in. Signing in once sends them in order, even after a restart. Stop keeps them paused.

- Sessions and side chats you start show your first words or the file name, then get a short title after the first answer. A name you set stays.

- Signing in on another computer can now finish when the agent listens only on IPv6 and Linux or Windows lists only IPv4 for localhost.
- Changing several settings in a row uses less data between computers. Each computer gets the changes since its last confirmed copy.
- The first minutes with Kuvo are new. It opens close to Chief, who moves back and shows in an example what he does, while Kuvo sets itself up behind it. Then come your plans, and the app closes around him with three things to do first. Answer the example or press Skip whenever you like: nobody waits for it to end.
- If setting up Kuvo takes long or fails, the first screen says why and what you can do. Close Kuvo halfway, and it goes on where you were.
- The plans you can sign in to are there at once, each once, with what it runs in: ChatGPT in Codex, Claude in Claude Code, Grok in Grok Build, Google AI in Antigravity, and GitHub Copilot, GitLab Duo, OpenCode Go, OpenCode Zen and Poe in OpenCode, also before OpenCode is installed. Plans that come with a key are under them.
- You can go on while an agent is still being installed or waits for your sign-in: a quiet line over Work Queue says so, and a click on it brings the plans back.
- Chief starts with three things from your own projects on this computer: changes you haven’t committed, a branch that may be ready to merge, or where you left off. Click one and it goes to Chief, who has your agent look without changing anything. To find them Kuvo only reads, and sends nothing. Where it finds fewer, you can choose or drop a folder, clone a repository or start something new.
- No plan yet? Use a Free Model lets Chief start with one that doesn’t learn from what you send. If every free model may learn from it right now, Chief says so and asks first.
- Setting up no longer asks for macOS permissions. After joining your other computers you can allow them at once, or later.
- When an agent needs Screen Recording, Accessibility or Full Disk Access, it can ask in the conversation. Turn it on for Kuvo Helper and all the agents waiting for it on that Mac carry on. Paused agents get the answer when you resume them. Choose Not Now to have them work without it.
- Coming from Kuvo Code 0.7.2, the first screen says which step the move is at, and then what came along. If it stops, you can try again, start fresh or download what it needs there.
- The first minutes work with the keyboard and VoiceOver, with larger text, in a small window and without motion if you’ve turned that off. In the rest of Kuvo, VoiceOver now reads out buttons, text fields and choices by name.
- Chief’s list of first steps is gone.
- A bot’s face seen up close comes to rest when nothing has gone on for ten seconds: it blinks and looks around now and then, and Kuvo uses less power.

- Removing a computer says it’s done only once that computer can no longer become the main one. If Kuvo can’t reach the internet just then, it says so and goes on trying by itself. If the removed computer did take over meanwhile, it lets go, and the computer that removed it leads again.
- A computer you add keeps its own subagents, skills and integrations, also where you once deleted one of the same name on your other computers. Before, those were left out without a word.
- When a computer’s disk is full, Kuvo goes on answering there, says what it couldn’t save, and works again once there’s room, without a restart. Before, parts of it could stop until it was started again. A full disk no longer closes the app either, where what it says goes into a file.
- The Files panel refreshes when a bot’s computer connects or restarts. Following a link back to a conversation brings back suggestions and checks the project’s current questions.
- Watching commands on another computer uses less data. Kuvo gets each label without downloading the conversation again and skips extra updates that Activity already receives.
- Finishing a long reply on another computer uses less data. Starting a computer also avoids sending the same setup details twice.
- Following a conversation on another computer uses less data as long replies and command output arrive. Opening the model picker no longer brings in other conversations’ work.
- Side chat tabs come back even if you hide the panel before their list arrives.
- When you leave a conversation, its side panel stops downloading updates. A covered window also pauses updates to the model picker, Library, Marketplace, Settings, Insights and Bring Your Bots Over.

- Kuvo’s updates arrive on slow connections too: the download has an hour instead of five minutes. An update can also be much larger than before, up to 1 GB, so a later version never gets too big for the one you have.
- A bot made on 0.7 goes on without asking after the update, as it always ran, and so do its scheduled checks. Before, it asked first until you chose a mode for it, and its checks waited for you. If you turned Full Access off on that computer, it asks.
- Kuvo uses less data between computers. Hidden conversations pause until you return, and Activity updates elapsed times on your screen without downloading the list again.

- After a restore, the Work Queue also keeps the last link, queue, description, due date, label or assignee you set on a computer still on beta 104, however much changed in the item since. What it doesn’t keep is in the item’s comments, also when the later choice was to clear it.
- A file on a Work Queue item opens after another computer became the main one: Kuvo gets it from the computer that has it. If that one is off, Kuvo says which.
- After another computer becomes the main one, the files of Work Queue items that aren’t done come along by themselves. Nothing comes twice.
- Removing a computer no longer loses files of Work Queue items that only it had: they’re copied to your main computer first. If it’s off, Kuvo says how many files may be only there and on which items, and you decide.
- A file taken off a Work Queue item goes from every computer that had it. Before, one could keep it, and later call a new file of that name “spec 2.txt”.
- If two computers each added a file with the same name to a Work Queue item, both stay, and each opens as the right one.
- The files of a permanently deleted Work Queue item go from every computer, also from one that was the main computer before.
- An item deleted on beta 104 no longer comes back because an older copy of it was edited.
- If two main computers each changed the same Work Queue item while they couldn’t reach each other, the comments and changes of both stay.
- A computer that remembers a permanently deleted Work Queue item no longer gets the whole list again every half minute from a main computer still on beta 104.
- If the file with your Work Queue goes missing, Kuvo says so and gets the list back from your other computers. Before, a main computer on its own went on with an empty list.
- A Work Queue item restored on beta 104 stays restored when an older copy arrives, even after the restore has dropped out of the item’s history.
- After a restore, the Work Queue keeps offline edits that still need your decision. A computer that remembers a permanent deletion keeps the item out of its copy and tells the main computer again if the first notice gets lost.
- After a backup restore or a change of main computer, the Work Queue combines edits and comments, keeps the other version of conflicting edits in the item’s history, and remembers permanent deletions. Items that need new numbers keep their original links.
- Work Queue imports keep their numbers after an interruption. Linked issues get a replacement number after a clash, slow connections avoid repeat transfers, and a worker stopping or another computer’s clock running ahead no longer overrides your choice of status.
- Undo can still put the files back if Kuvo stops while a session is being moved to a project, and also in the moment an update takes in what earlier versions kept for it.
- Any number of settings you change while your main computer is away wait for it, and reach it in the order you made them. Before, no more than 200 could wait.
- Never, when Kuvo offers to save a sign-in, works however many sites you said it to: past 1,000, the first one can be offered again. Before, it was refused.
- When the settings your computers share take up all their room, Kuvo lets go of what they were before, and takes your change. Before, it could refuse it.
- A computer you removed can’t become the main computer any more. That could happen when another took over before it had heard of the removal, and your old main computer then couldn’t save changes. It holds also when the one that removed it went to sleep right after.
- A Mac you removed from your computers can join them again with a code, also after it was off, and while another computer leads that hasn’t heard of the removal. It’s on its own from then on, with its conversations, projects, bots and sign-ins. Before, it stayed part of the setup it was removed from and refused every code.
- Subagents you made on a computer come along when it joins your others with a code. One with the same name as another of yours is added beside it, like reviewer-2. Before, a Mac with subagents couldn’t join.
- Your instructions for every session come along when a computer joins your others with a code: what your setup’s text doesn’t have yet goes below it, once. Before, a computer with instructions of its own couldn’t join.
- A computer with passwords or keys in its Vault can join your others with a code, and brings all of them, with who may use each and what you paused, also when its Vault was locked just then and opens later. Before, it was refused.
- A computer that’s alone again after you removed your others can join another setup with a code. Before, Kuvo went on saying it had a setup with other devices.
- If the computer or Kuvo stops while Kuvo makes one of its databases, as right after an update, Kuvo starts again and goes on with everything it had. Before, it could fail at every start after that.
- A computer that’s alone after you erased another ends its connection ten minutes later, instead of keeping it until something else happens.
- Making the computer you’re at the main computer no longer says that the old one isn’t answering when the change went through.
- When another agent gives a bot something to do, the bot no longer notifies you of what it’s about to do. You hear from it for a result, a problem or a question of yours, and once it has started sessions or handed out work.
- What you write while a browser step, a sign-in, a code or a Vault request waits for you reaches the agent at once, in the same turn, with every coding agent. The browser's card goes away; a Vault request stays for you to answer.
- A long quiet step, like a build or a deployment, no longer ends the answer halfway as if the agent were done. Before, that could happen after you wrote to it while it worked.
- A code you give for a page is typed like on a keyboard, so pages with a box for each digit get all of it. If a page takes only part of it, the agent knows, and it never sees the code itself.
- When an agent needs you to do something on a page, Open Page on its card shows that page beside the chat. The card goes away if the page is closed.
- On a Mac that several people use, Kuvo Helper is in the lists in System Settings from the first permission you allow, also right after moving from Kuvo Code 0.7. Before, it could be missing there.
- On a Mac that had an early beta, Kuvo takes away the old Kuvo Helper that beta left behind.
- If Kuvo Helper is on in System Settings and Kuvo still waits, the row says how to put that right.
- One question in the conversation shows what a project wants to run and where it would send requests. If a project can both run programs and redirect requests, the question explains both. Keep Off and Allow take effect from the next turn. You can change your mind in Settings › Permissions › Project Tools.
- What a project's own files would start by themselves, like hooks, tool servers and sign-in helpers, waits until you've said yes to it, in Claude Code, OpenCode, Codex and Grok Build. Until then the agent works there without it, and still has the project's instructions, skills, commands and agents. When any of it changes, you're asked again. A file agents could read in different ways waits for your answer too.
- In Full Access a project's own programs start without asking, unless you turned them off. Settings › Permissions › Project Tools lists what started, with Turn Off. In every mode a project's tool server no longer takes the place of your own server with the same name. If your answers were lost, or a project you turned off was moved or renamed, Kuvo asks again, in Full Access too.
- A session keeps its own rules, for what it asks about and what it never does, when you pick another mode for it or move it to another computer.
- A group chat no longer stops for good when you, or another agent, write to its leader or a member while they work on their turn in it. They answer you in their own chat, and the discussion goes on.
- When Send Now, a restart or an agent that quits cuts a turn in a group chat short, its leader gets the turn again, and nobody is asked the same twice. A leader that ends its turn without asking anyone gets one more. If that one ends the same way, the chat says so and waits for you.
- When a restart, an update or an agent that quits cuts off work a group chat handed out, whoever has it goes on with it by itself, and what waits for it still comes. Before, the chat called it cancelled and the rest never started. What you stop yourself stays stopped.
- When a restart cuts a member’s answer in a group chat short, the chat says its turn was cut off, no longer that it stopped.
- When a computer is off for half an hour while it works on its part of a group chat, the leader hears of it once and can wait, do the part itself or give it to someone else. Once that computer is back, it goes on, or begins what still waited there, only if the part is still its own, so nothing is done twice. Before, everyone waited for up to a week.
- A group chat’s member says since when its computer is offline.
- A new member that can’t be started for a group chat says why on its row, instead of that it was deleted.
- Ask a group chat’s leader in its own chat to go on, and it takes the discussion up where it stopped, with the answers there already.
- After the first setup, Kuvo opens Chief’s conversation however the setup ended: also if you skipped a step, closed Kuvo right after, or came from Kuvo 0.7.2. If Chief is still being made, Kuvo says it’s loading instead of showing an empty view first. After that, it opens where you left it, as before.
- A bot or group chat pinned alone on top of the sidebar stands in the middle, and moves to the left once another is pinned beside it.
- Installing a coding agent no longer ends after 10 minutes on a slow connection: it goes on for as long as something moves. One that stands still for a minute and a half is stopped, tried once more by itself, and then says why.
- What stopped an install is said in a short sentence, such as no connection or no room, with Try Again.
- Signing in to Grok Build the first time no longer runs out of time while Kuvo gets what it needs. The sign-in says it’s downloading, and its page opens when it’s ready. If the connection breaks, it goes on from what was loaded.
- If an agent doesn’t open its sign-in page, Kuvo says so after a minute and a half, also when you sign in on another computer.
- Cancel and Try Again work at any moment of an install or a sign-in, also after Kuvo was restarted in the middle. An install that was under way then goes on by itself.
- OpenCode is found right after its install also where its installer doesn’t add it to your terminal’s settings, as with bash on a Mac. Before, Kuvo called that a failed install.
- Cancel also gives up a key you pasted for Grok Build, Codex or one of OpenCode’s providers while Kuvo still gets what the agent needs or checks the key. Before, the key could be saved after you cancelled.
- An OpenCode install that goes on after Kuvo was restarted no longer says it failed when it worked.
- If an install is cut off halfway, by a full disk, Cancel or a restart, Kuvo no longer takes the half program for an installed one. It offers Install again, and that installs it.
- Installing, updating or signing in to an agent yourself is no longer slowed down or held up while the computer is busy.
- Kuvo keeps its normal priority when an agent updates or restarts it, so it stays quick while the computer is busy. On Windows it no longer runs below normal priority.
- When a command an agent runs on a Mac wants to control another app, macOS asks you once for each app. Before, it could refuse without asking.
- Grok Build’s limits in Kuvo’s menu bar show Grok’s mark again, not a letter C.
- Agents reach Kuvo’s tools by a private connection only your own account can open, also while Kuvo restarts for an update. Agents at work through the update keep theirs until they start again. Where that connection can’t be opened, the agent is told why at once instead of waiting.
- Integrations work, and you can sign in to them, also when Kuvo starts on a computer with a full disk.
- The MCP servers you added come to agents by that private connection too, and an agent at work when Kuvo restarts goes on with them in the same turn. Agents that couldn’t take them before now have them.
- Grok Build reaches Kuvo’s tools and your MCP servers by the private connection too, and Kuvo opens no local port for agents any more. The one agents from before the update still use closes with the last of them. If a rule of your team keeps Grok Build from reaching them, the session says so.
- A session you move to another computer works there with what that computer allows, from its first message. One set to Full Access asks first where you haven’t confirmed Full Access, and has it back once you do. One from before Kuvo had these modes starts there like a new session. The mode you see is always the one it works in.
- An agent's watch goes by its session's mode each time it checks. Where the session asks first, as after a move to a computer without Full Access or once you turn Full Access off, the watch waits, the session is told, and it goes on by itself when it may.
- After this update, a watch in a session that asks before commands pauses until you allow it, also one you had approved: older versions didn’t keep whether you had. The list of wake-ups says so, shows its whole command and lets you allow it there.
- Only bots set watches now, with their own tool, which asks you about the check where it must. `kuvo-wake watch` sets none any more, also when you type it yourself: ask a bot for it. `kuvo-wake add`, `list` and `cancel` work as before, and watches you already have keep running.
- Turning Full Access off on a computer also holds for sessions from before Kuvo had modes: they ask first, and their watches wait. A branch of such a session starts like a new one.
- When you remove a computer, the Kuvo app on it loses its access to your other computers at the same moment. After this update each app is let in again by its own computer, by itself, whichever computer updates first.
- A new sandbox installs Kuvo and joins your computers again. With beta 104 it never got past its first start.
- Restart to Update brings Kuvo back within seconds, also while another account on your Mac has Kuvo open. The update goes in, and the other account’s Kuvo keeps running until it restarts.
- If another account on your Mac has Kuvo open, quit it there before you update from beta 104. Later updates don’t need that.
- If the update can’t go in, Kuvo opens as it was and says what’s in the way. That includes a Mac administrator’s password nobody enters within two minutes.
- If a new version of Kuvo crashes as it opens, the version before opens by itself, also while nothing else of Kuvo runs.
- An app that’s older than your computers no longer calls them Unconfirmed. They show as up to date, and only the app is left to update.
- Send Feedback has no checkbox any more. One line says that your Kuvo version and system are sent too, and which they are. If Kuvo updated since you wrote your message, it goes with the version you have now.
- A checkbox’s words no longer turn blue under the pointer, as if they were a link. The box itself answers instead, also when it’s ticked.
- If moving from Kuvo Code 0.7 fails on a Mac, you can start fresh beside trying again. Kuvo opens empty, and everything from 0.7 stays on your Mac as it was. Computers you added join again on their own.
- Messages that were still waiting for another computer in Kuvo Code 0.7 are brought along.
- While moving from Kuvo Code 0.7, Kuvo says when macOS is waiting for your password, and waits as long as you need. A move that gets nowhere for 10 minutes ends and can be tried again.
- Removing Kuvo with everything on a Mac says when that includes what Kuvo Code 0.7 left there.
- A message you send while an agent works is no longer lost if you stop the agent, or its process ends, before it reads it: its next turn gets the message. After a restart, Kuvo asks the agent whether it read the message. If the agent can't say, the message stays in the queue so you can send it again.

- Work an agent began by itself goes on after its process ends or you switch its model.

- Stopping while Kuvo saves an Undo snapshot keeps the whole message. If a connection breaks during a steer or a resumed turn, Kuvo checks for delivery before offering Send Again.

- If an agent may have received a message before the connection broke, Kuvo checks with that agent. If delivery is still uncertain, the message stays in the queue so you can send it again.

- A new sandbox is ready in a few minutes. After five, Kuvo says it’s taking longer than expected; before, it waited half an hour to say so.
- A checkout that was cancelled or ran out no longer says you weren’t charged: one you paid still counts, and Kuvo tells you to close its page in your browser if you didn’t.
- Add a Computer shows renting one from Kuvo as a third way, under a computer with a screen and a server. In a narrow window Join Your Computers no longer squeezes the words beside it.
- The work licence comes with Medium and Large, no longer with Small. Plans says so, and tells you before you buy or change a plan what happens to the licence you have. A Small you already rent keeps its licence.
- Plans no longer marks prices as launch prices.
- Computers from Kuvo has its own button at the foot of the sidebar, beside your plans’ rings.
- Moving a sandbox to a bigger plan needs room for it. When there’s none, Kuvo says so before anything is charged. You can always move to a smaller plan.
- When you’ve bought several sandboxes together, you can cancel just one: it works until the end of what you paid for, and the others go on and renew without it. Before, cancelling one ended all of them. An older version of Kuvo cancels none of them, and says it couldn’t.
- When Kuvo asks whether to cancel a sandbox or your licence, the other button says Keep Sandbox or Keep Licence.
- Changing the plan of sandboxes you bought together names every one that changes and what they cost together.
- Plans offers no other size for a sandbox while Kuvo can’t read what its plan covers. It says so and lets you try again.
- You can switch a sandbox between monthly and yearly billing without changing its size. Plans says when the change starts and that you’re charged then, and lets you take back a change that’s waiting for the renewal.
- An email that waited to be sent no longer says your sandbox or licence stopped once you’ve renewed it.
- A cancelled sandbox says until when it works, not that it renews.
- Moving a sandbox to a bigger plan needs only the room it adds, so Plans offers it even when a new sandbox of that size is sold out.
- If you cancel a sandbox right after paying, you still get it for the time you paid for.
- You can’t pay for the work licence twice by opening two checkouts: Kuvo gives you the open one again. If both get paid anyway, the second is cancelled and refunded, and you get an email about it.
- A work licence you turned back on in the billing portal stops renewing when you buy or change to another plan that includes it, as Plans says before you pay.
- If changing a plan is cut off halfway, the plan and price you had stay as they were, including a smaller plan waiting for the renewal.
- Kuvo keeps checking your payment when it’s asked to slow down, instead of saying it can’t confirm it.
- Plans says “You’re on the list” only for the size you asked for last, the one Kuvo keeps.
- When your main computer was a sandbox whose plan ended, Kuvo asks you to open it on another computer, not on a Mac.
- While you pay for a sandbox it’s reserved for five minutes: Kuvo shows the time left, and what you can do when it ends. Cancel or quit, and the spot is free again. Others on your network never stop you from buying.
- If Kuvo can’t check your payment for a moment, it says so and keeps trying.
- The work licence can be on sale while sandboxes aren’t. Plans then shows it first, and you can still ask for an email when sandboxes are back.
- After an update, a resumed agent’s new answer can replace its unfinished draft, even when it starts with different words.
- After a restart, several messages sent during one answer stay beside the right words. Kuvo counts finished steps and Claude Code charges once, even if the turn was interrupted.
- Marketplace takes Kuvo’s list only when it’s signed by Kuvo. If the list can’t be checked, Marketplace says so and shows the last good one.
- In the Vault, you can pick any of your bots for “Only Some” and “Who Can Use It”, whichever computer it lives on. More than eight are a list you can search by name or computer.
- A deleted bot’s access to a Vault item can be removed.
- “Who Can Use It” follows changes made on another computer while it’s open, so saving doesn’t give back access that was just taken away.
- When a Vault item is kept only on one computer, Kuvo says which bots live elsewhere and can’t use it.
- An integration, a bot or a skill that changed after you were shown it isn’t added until you’ve looked at it again, also on another computer and when an agent asks.
- A ready-made bot is added only with the skills shown with it: where you have another skill by the same name, Kuvo says so and adds nothing. A suggestion in New Bot that changed after you picked it says that before a bot is made.
- When a bot works by itself, its chat stays quiet: its face and its row in the sidebar say that it’s at work. The working line shows once you write or answer, until you have your answer.
- A bot no longer shows Done for a moment when its session stops at a usage limit or an error.
- A conversation no longer keeps saying it’s stopped at a usage limit after that limit has reset.
- A bot moved to another computer can change its own memory there straight away, without being asked for permission first or Kuvo restarting.
- A bot that moves to another computer no longer jumps back to its old one for a moment in your other computers’ lists.
- A chat that moves to another computer stays in the list the whole time.
- What Kuvo suggests you write next sounds more like you and fits better: it's made from your last 15 messages in the conversation too, from what the bot or session is for, and from whole answers instead of shortened ones, so a question in the middle of a long answer is seen.
- What Kuvo suggests you write next knows an answer you got also when the agent wrote to you again after it, like when a session reported back. It could suggest asking the same question again.
- Opening, closing or resizing a side panel keeps your place in the chat, even halfway through a long paragraph.
- A long bot job scrolls beside the chat without its paragraphs overlapping.
- In Settings › Sessions, “Archive sessions nobody used” shows just the title and your choice.
- Messages stay still as agents start and finish steps. When the working line goes away, its space closes smoothly in sessions, bot chats and group chats.
- Kuvo offers older saved logins on the same host and asks before using one on a different port. A login saved for that port takes priority.
- Marketplace sign-ins and renewals work through your computer’s configured HTTPS proxy again.
- Kuvo keeps updating when it can’t read or save the last update check.
- Kuvo can open and update while macOS asks about moving saved sign-ins.
- When a Vault list is too large, Kuvo tells you once and waits for a change before asking that computer again. It can still get the list from another computer.
- Project copies explain the size limit and how to fit. Bring Back uses the available disk space if your work has grown past that limit.
- Bringing over saved sign-ins from Kuvo 0.7 continues past conflicting passwords and leaves the originals in Keychain.
- Grok Build can still use an earlier copy of the same SDK while its update is unavailable.
- After turning betas off, Kuvo says you’re up to date while your beta is ahead of the stable release.
- Quitting Kuvo clears a value you just copied from the Vault if it’s still on the clipboard.
- If macOS can’t verify an installed Kuvo, the terminal installer explains how to replace it and keep your work.
- Removing a computer clears its cached lists and conversation pages from the other computers.
- The Vault pauses comparisons for a minute after repeated mismatches.
- Kuvo reports a failed check if the update list goes missing or falls behind a known release on that channel, including the installed version on the first check.
- Kuvo limits the memory used while a Work Queue or Vault list arrives in pages.
- Grok Build refreshes an earlier install once on next use and then uses the package versions shipped with Kuvo.
- Each computer can follow up to 64 conversation streams from another computer, leaving room for the rest of your setup.
- The 4 GiB limit for a project copy now applies to the unpacked files as well as the download.
- Kuvo stops reading an unusually large sign-in reply from a connected service.
- Kuvo asks clipboard histories to skip values copied from the Vault where supported. It clears its copy after a minute if you haven’t copied anything else.
- Windows Setup and Kuvo’s launcher use the system’s libraries and include the runtime they need.
- The terminal installer on a Mac checks Kuvo’s signature before it opens a copy you already have.
- A session you move to another computer works there with what that computer allows, from its first message. One set to Full Access asks first where you haven’t confirmed Full Access, and has it back once you do. One from before Kuvo had these modes starts there like a new session. The mode you see is always the one it works in.
- An agent's watch goes by its session's mode each time it checks. Where the session asks first, as after a move to a computer without Full Access or once you turn Full Access off, the watch waits, the session is told, and it goes on by itself when it may.
- Turning Full Access off on a computer also holds for sessions from before Kuvo had modes: they ask first, and their watches wait. A branch of such a session starts like a new one.
- When you remove a computer, the Kuvo app on it loses its access to your other computers at the same moment. After this update each app is let in again by its own computer, by itself, whichever computer updates first.
- Changing a shared setting, a label or a Vault item writes less to disk on each computer in your setup.

- A restart between attempts, or just as an answer finishes, keeps the conversation’s token and cost totals.
- Restarting twice while restoring a conversation keeps each part of an answer on its own side of your message and counts the step once.
- If Kuvo stops while restoring an answer, the conversation’s totals still include the tokens and cost of every saved step.
- After an update, a message you sent while Codex was working no longer makes its answer or a tool result appear on both sides of your message.
- If you choose Stop and Send Now for two messages waiting on the same command, an update during the first answer no longer interrupts it to send the second.
- Using Stop and Send Now on another computer after the command ends leaves the new turn alone. Older apps show why the message is waiting without offering a stop they can’t send.
- A message waiting for a Codex command still goes through after you change models and restart Kuvo twice.
- Insights keeps the new title when usage arrives after you move and rename a conversation. Rechecking the conversation leaves earlier prompts with the provider that handled them.
- If Kuvo stops again while restoring a conversation, it keeps finished tool results and later steps, even those it hasn’t replayed yet.
- Changing models after a turn ends no longer hides its outcome if Kuvo stopped before saving it in the conversation list.
- Renaming a conversation updates its title in Insights without reading its messages again. Choosing a different model leaves earlier usage with the model that produced it.
- You can stop a Codex command even when only its process ID is known. Switching agents lets a waiting message go. Stop and Send Now leaves newer commands alone, and retrying a message stops no background commands.
- A second interruption while Kuvo resumes a turn keeps the results of tools that finished before the update. A restart also recovers the last turn’s outcome if only its transcript was saved.
- Kuvo waits less for the disk while a reply streams. If the computer loses power, the unfinished part of the current step may be missing. Sent messages and finished steps stay saved.
- If a command Codex left running holds up your next message after an update, you can wait for it to finish or choose Stop and Send Now. In a narrow window the message and action take priority. Hover over the message to see why it’s waiting.
- Kuvo writes much less to your disk while agents work: a file that says the same as before isn't saved again, and more changes save only what changed.
- A computer that was off or restarted gets only what changed meanwhile. Before, it could be sent every archived conversation again, more than once.
- After an interrupted move, an empty folder left on the receiving computer no longer blocks another attempt.
- Moving a conversation with many subagents takes fewer disk writes on the receiving computer.
- Moving a conversation waits on fewer disk writes while keeping the original safe through the handoff.
- Restarting Kuvo skips disk writes for unchanged bot files and an up-to-date conversation list.
- Adding or changing something in your Vault saves only that, however much the Vault holds. After this update has settled in, beta 104 and earlier can’t read the Vault on that computer any more, and leave its items as they are.
- When this computer’s Vault files are damaged, Kuvo says that nothing can be added and that your passwords are left as they are, instead of asking you to add everything again.
- A Vault change that can’t be finished, because the Keychain refuses or the disk is full, is tried again less and less often, not without a pause.
- Starting and stopping Kuvo saves only the conversations that changed, not the whole list.

- If you stop a message just before it goes to your agent, even during a retry, the agent gets your full message with the next one. Long pastes stay whole and the agent knows which files to open.
- Changes you make while Kuvo checks an update wait until it knows which version will keep them. A failed update could lose a Work Queue note, a group message or a setting that appeared to be saved.
- If you press Stop or Send Now while an agent is starting, your next message brings along the one it missed, including the paths to its files.
- Storage can put away a worktree while checking what deleting its session would remove. That check could make Git say the worktree was busy or had changed.
- Opening the model picker no longer starts Codex a second time to check a version Kuvo already knows.
- Kuvo does less disk work when starting up, especially after an update.
- After an update, new Codex conversations use the new permission checks even while another is waiting for your answer. If a conversation needs to switch Codex processes while it still has background work, Kuvo asks you to retry after that work ends.
- A computer you remove, or erase from afar, hears it whenever it's back within a year, also when another computer became the main one since, or when it was the main computer itself, like a lost laptop. Before, it lost its access but could keep its data. The computer that removed it says so once and then needs no connection for it any more.
- If you put your main computer back from a backup, what you changed since then stays: passwords, logins you removed, who may use one, pauses and your setup’s settings. Your other computers give it all back. Before, the older ones could come back on every computer.
- A phone or computer you remove stays removed when another computer becomes the main one without having heard of it, as with two laptops you use in turn. Before, it had its access again. An erase you asked for still happens too.
- Settings you changed on your main computer while the others were off are kept when another one takes over, like names, instructions, labels and starred models. Where you changed the same one on both, the main computer’s stays: a label or subagent you deleted there stays deleted, a newer text of your instructions isn’t replaced by the older one, and no two labels or subagents end up with the same name. With three or more computers the main computer’s can also hold for a whole group of settings changed on both, like all names; labels you added are kept. What isn’t taken is kept in `run/settings-not-taken.json` in Kuvo’s folder.
- If two of your computers were each the main one for a while without hearing from each other, the next main computer keeps what was added to the Work Queue on both. Before, it could keep just one’s.
- A computer goes on answering while a long Vault is read or saved.
- A password you changed while your main computer was away is no longer lost where the next main computer had an older Vault.
- On Linux, Kuvo’s browser can use the protection that comes with Google Chrome or Chromium. If it runs without that protection, the computer’s page in Settings explains what helps.

- Kuvo remembers messages from updated computers even when the first one was just a status report. This helps keep an old message from restoring a Vault permission you took back. If you return to beta 104 or earlier, messages without dates can still count again.
- Your sign-in code keeps working for its ten minutes even if another code is sent. After the usual limit, a new network can still request a code up to the daily inbox limit.
- Kuvo counts changing IPv6 addresses on the same network together when limiting requests.

- The relay has room for 250,000 setups. Daily limits on new setups from one network leave room for others, and returning computers keep their place.

- Messages you queued while an agent was working go on in order if Kuvo restarts or an update interrupts the turn. If you pressed Stop, the queue has been quiet for over a day, or Kuvo can’t tell how long it’s been, the messages wait for you to press Resume.
- A sandbox joins your computers only for a checkout started on them, and only as many as you chose there. Kuvo’s account service alone can’t add one. A sandbox bought with an earlier beta that hasn’t joined yet when you update doesn’t join by itself any more.
- On Windows, Kuvo checks paths from agents, pages and messages before looking up a file. You can still work in a network project and use files in WSL.
- Only the terminal you’re using can copy to your clipboard.
- Kuvo checks with your computer before opening a shared file and shows programs and scripts in their folder.
- Checkout and billing links open only on Creem’s payment sites.
- A Vault sign-in saved for a specific port only fills on that port.
- A public Marketplace service can’t send Kuvo to your local network to sign in. Your own local services can still sign in there.
- Your computers follow, and are removed or erased by, only a computer that your own setup added. Before, they took the word of Kuvo’s relay server for who the main computer is, so someone in control of that server could have taken them over.
- Your permission rules also apply when an agent uses Kuvo’s browser, shows or attaches files, makes a project, adds a skill or service, or sets a watch. A watch tells its agent once if a new rule pauses it and resumes when the rule allows it again.
- The app, its messages and its agents now use the name Kuvo throughout. The Mac download is called `Kuvo.dmg`.
- The Vault holds tens of thousands of logins, and all your computers have them. Each login is saved by itself, so bringing over a whole password manager takes seconds, not minutes, and adding or changing one stays quick.
- You can bring over a password manager’s export also where you have several computers and the Vault is still empty.
- A login you add while your main computer can’t take it, like in the middle of an update, stays on that computer and goes to the others as soon as it can. If another login has its name by then, it gets the computer’s name behind it.
- A computer that was away never takes a login you removed back into your Vault. One that was away too long to know whether you removed a login keeps it paused, for you to remove or resume.
- If you use your computers one after the other, one that was the main computer while it was on alone follows the current main computer when it’s back. Before, it could keep to its own older setup, and neither got the other’s changes.
- What an agent asks Kuvo to do, here or on another of your computers, isn't done twice after a restart, a crash or an update in the middle of it, however late it's asked again. Where Kuvo can't note it first, like on a full disk, it does nothing and says why. The thousands of small files this took before are now in one database, those of the Vault too, so moving a conversation from a computer that has done much begins sooner.
- What an agent asks Kuvo to do, here or on another of your computers, isn't done twice after a restart, a crash or an update in the middle of it. One asked for more than 30 days ago that Kuvo no longer knows of isn't done, and the agent is told so. Where Kuvo can't note it first, like on a full disk, it does nothing and says why. The thousands of small files this took before are now in one database, those of the Vault too, so moving a conversation from a computer that has done much begins sooner.
- **Send Now** stops what the agent is doing and gives it your message right away again, with every coding agent, also while a command runs for minutes. In earlier betas it waited for the step, or on Antigravity for the whole answer. The conversation doesn’t say “Stopped” for it, and what else waits goes after it.
- With an agent that can’t take a message partway through its answer (Antigravity), Return and the send button queue your message for after the run, in the order you wrote them. Kuvo used to promise “At its next step”. A message that waits there offers **Send Now** instead of Steer.
- What waits in a conversation that was stopped goes in the order it came once it goes on, and what you or an agent queue after that goes behind it. One message its agent may already have no longer keeps all the others waiting. An agent that resumes a session is told whether its first message went, or what it still waits for.
- Wake-ups and watches are kept safely in one place on each computer, and yours come along with the update. One that’s due while Kuvo updates or restarts goes once: it isn’t lost and doesn’t come twice. For the first minutes after this update, until Kuvo is sure that the new version works, they wait and can’t be changed. If those of one bot or session can’t be read, all others go on, that one says so, and it’s tried again by itself.
- Kuvo’s databases, which hold your messages, wake-ups and settings, can only be read by your own account on a Mac or Linux computer, also those an earlier version made.
- A file you send to a session on another computer can be up to 50 MB, instead of about 4 MB. If the connection drops, it goes on from where it stopped.
- Wake-ups and watches are kept safely in one place on each computer, and yours come along with the update. One that’s due while Kuvo updates or restarts goes once: it isn’t lost and doesn’t come twice. For the first minutes after this update, until Kuvo is sure that the new version works, they wait and can’t be changed.
- A wake-up, a watch’s news or the end of a command that’s cut off just as its agent starts on it, by a crash or a power cut, goes again by itself. With Antigravity and Grok Build, which can’t say whether they got it, that happens once. A repeating wake-up also keeps coming when an earlier one got stuck, also where its agent couldn’t start: the next one takes the stuck one’s place in the queue.
- What waits in a conversation that was stopped goes in the order it came once it goes on, and what you or an agent queue after that goes behind it. One message its agent may already have no longer keeps all the others waiting. An agent that resumes a session is told whether its first message went, or what it still waits for. One that stops a session just as it’s given a message is told that message may not have arrived.
- Uninstalling Kuvo in a terminal on Linux waits for a Kuvo that takes long to look through its worktrees. After a minute it took it as not running and removed it, and your other computers kept showing that computer. It says what takes so long now, and if Kuvo runs but doesn’t answer, it removes nothing and says how to stop it.
- Kuvo looks at several worktrees at once, so removing Kuvo, or its list of worktrees, takes much less time where there are hundreds.
- An agent that stops, starts or answers a session on another computer hears how it went once. Now and then it was told twice.
- What an agent asks Kuvo to do, here or on another of your computers, isn't done twice after a restart, a crash or an update in the middle of it, however late it's asked again. Where Kuvo can't note it first, like on a full disk, it does nothing and says why. The thousands of small files this took before are now in one database.
- One of your permission rules that can’t be read no longer keeps the others from holding. A newer Kuvo or an old settings file could leave one, and it stopped new sessions from starting, or left every “Never allow” out. Now you’re asked about what it may be for, and Settings › Permissions says so and can remove it.
- What a conversation is never allowed on its own, like one brought in from OpenCode, holds in the sessions it starts on the same computer too, also once your rules in Settings › Permissions change.
- What you never allow, or always want to be asked about, holds in Codex too when a Codex rules file allows it. Such a file, in a project’s `.codex/rules` or your own, had Codex run the command without asking Kuvo. It also holds for commands Codex never asks about, like `ls`. This needs Codex 0.173.0 or newer.
- A rule you add or change in Settings › Permissions holds from an agent’s very next command, in the conversations you have open too. For a few seconds after the change, agents still went by the old rules. In Full Access, your very first rule holds for Codex and Antigravity from your next message.
- OpenCode starts however many permission rules and subagents you have. On Linux, about 1,400 rules, or as much text in subagents, kept every OpenCode conversation there from starting, with “Argument list too long”.
- What you never allow holds in OpenCode conversations too when another rule allows more. With `git push --force*` never allowed and `git push *` allowed after it, OpenCode ran a forced push without asking.
- A project's own OpenCode settings can't allow what Kuvo asks you about or what you never allow. Rules a project gave to OpenCode's agent or to a subagent of its own used to let commands and changes through without asking.
- The files and changes of a session on a Windows computer open from your other computers too. And on Windows and Mac, a folder written with other capital letters, like `C:\App` and `C:\app`, no longer becomes a second project.
- Find in a conversation answers at once, however long the conversation is and whichever computer it’s on. It covers everything back to the very first message, starts at the newest match and says exactly how many there are. **Esc** takes you back to where you were reading.
- Going to an old message, from Find, a link or a search, opens it right away, without reading everything after it first. You can read on from there both ways, and the arrow button takes you to the newest.
- A very long conversation takes far less memory in the app.
- Settings are saved together in one place, so a change is kept whole or, if it can't be saved, says so. In the first minutes after this update, a change to Full Access, how sessions start or whether your other computers may start work here asks you to try again a little later: if the update had to be taken back, it would be lost.
- Deleting a Grok Build conversation or bot deletes everything Grok Build kept of it on that computer too, its subagents’ conversations and long command output included. A Grok Build conversation from before this update goes on with a fresh agent that’s given the conversation so far.
- If the settings on a computer can’t be read, you can start over from there: **Start Over…** says first what goes back to how it was, what comes back by itself and what stays. The file that can’t be read is kept beside the new one, each time.
- Settings are saved together in one place, so a change is kept whole or, if it can't be saved, says so. In the first minutes after this update, a change to Full Access, your permissions, how sessions start or whether your other computers may start work here asks you to try again a little later: if the update had to be taken back, it would be lost.
- Chief stays your main bot whatever you ask of it. What it’s for is Kuvo’s now, and a request can’t replace it: its **Job** page shows it, with what you added under it. A Chief that lost its role to a request has it back.
- A bot takes what you ask as a task and keeps its job. It adds to its job only what should hold from now on, and asks you on a card before another job takes the place of its own.
- Editing a message you sent a bot also takes back what the bot changed about itself since: its job, name, personality, model, memory, and the wake-ups and watches it set or canceled. A wake-up whose time passed meanwhile isn’t sent late, and Kuvo says so. What you changed yourself since stays.
- Chief and every new bot start with **Full Access**: they work without stopping to ask at each step. Bots you already have keep their access, and your own sessions start as you set them. To have bots ask first, turn **Full Access** off in **Settings › Permissions**.
- When a bot or another session puts a session that’s working on another model, it finishes the step it’s at and goes on with the same work there by itself. It used to end its whole turn on the old model first. It waits for its subagents, a question to you and a summary under way. Grok Build can’t be moved in the middle of its work: its next turn is on the new model.
- Picking another model, effort, account or coding agent for a session or bot that’s working does the same: it takes over right after the current step, and the work goes on by itself. It used to count from your next message.
- The line about such a switch is short (“Kuvo Foreman switched to Opus 5.6 · Low”) and never runs out of the chat, also in a narrow window.
- **Unlink + wipe** of a computer without the app finishes on your main computer too when a file there can’t be deleted. It stayed “pending” for good. The rest is erased, and the next Kuvo installed there tries that file again.
- Group chats from earlier versions are today’s group chats now, with their bots and messages. They rest until you write in them. A planned meeting is in a bot’s schedule from then on.
- Rename or delete a group chat: right-click it, or press **⋯** beside its title. Deleting takes its messages and results. Its bots and sessions keep their own conversations.
- An agent’s answer that’s very long (over 256 KB) no longer keeps a group chat from opening: the chat shows its beginning, and all of it comes with it as a file.
- On Linux, Kuvo needs two to five times less of the processor while many conversations are at work, and gets through them faster.
- What an agent posts in a group chat is no longer refused now and then with “Kuvo couldn’t confirm whose answer it is”. On a busy computer its call could arrive a moment before Kuvo had saved the step it belongs to.
- A subagent’s last words are kept when Kuvo stops or updates before they’re saved. On a slow or busy disk they could be lost, and the subagent showed as interrupted.
- Changes made just after Kuvo crashed or was cut off are saved at once: to projects, the vault, a bot on another computer, a conversation’s title, a worktree or a move. For ten seconds they could be refused, and a conversation’s could take over a minute.
- A question or approval that comes just after Kuvo crashed or was cut off always gets its notification. Those of the first ten seconds could be lost, and then showed only in the sidebar.
- A group chat is saved piece by piece, however long it is: one with thousands of messages wrote all of itself again for each new one. If a single message or chat can’t be read, all others still open.
- A long group chat opens at its latest messages, and earlier ones load as you scroll back. Following one on another computer sends only what changed.
- When a group chat on another computer doesn’t open, it says why: that computer isn’t connected, didn’t answer or couldn’t open it.
- Moving a conversation works on a computer that’s in use, however much it has done before. It was refused for a minute or more with “still indexing the receipts”, and on a busy computer every time.
- A move whose other computer has gone quiet says that it’s waiting on a busy computer too. Now and then it never said so.
- A move says so in its result when Kuvo couldn’t read some of its records of what was sent between your computers and left them behind.
- A computer whose clock ran ahead and is set right again doesn’t do again what an agent asked for before.
- What you never allow counts on all your computers, however many rules there are. With over 500 on one computer, its rules weren’t shared at all, and nothing said so. The page now names the rules there’s no room for on the others.
- Files you attach stay as long as their conversation. They used to go after 14 days, and a picture pasted into something you hadn’t sent yet after a week.
- On a Mac, a picture that a conversation, your Library and an agent’s files all have takes its space on the disk once. Deleting it in one place leaves the others as they are.
- Deleting a conversation that has files no longer reads all your other conversations each time, which took up to a minute with thousands of them.
- A file from a conversation you deleted stays while a wake-up, a watch or a bot’s job still names it.
- When a file an agent made is deleted, Kuvo keeps its last copy for 30 days, then clears it. It keeps the copy for good if the file is pinned or an agent showed it to you. Settings › Storage says so.
- Kuvo keeps its list of the files your agents made once instead of twice. On a busy computer that frees more than 100 MB.
- **Delete everything** takes your sign-ins, keys and the Vault first, and a file it can’t delete no longer stops the rest: Kuvo names the folder that stays. If the computer goes off half way, the next Kuvo you install here finishes it, and Git forgets the worktrees that went.
- Removing Kuvo and keeping its data signs out all it can, also when one sign-in can’t be cleared.
- A bot’s settings name the model it really runs on, also after you switched it in its chat. “Model unavailable” shows only when it can’t run.
- On Windows, an agent can set its wake-ups from its shell too, with `kuvo-wake`. On every computer that command now asks Kuvo itself. While Kuvo restarts it waits, and it says so when Kuvo isn't running or when it isn't known whether a change went through.
- A long question named in a conversation (**Asked: …**) stays inside the column, cut off with “…”. An answer an agent gave to several questions of another session at once reads as words, each question with its answer, instead of as code.
- A conversation that reaches its usage limit, or that you stop, right after your message always waits as it says. On a busy computer that wait could be lost, and what was waiting then stayed where it was.
- What Claude Code left running in the background goes on when Kuvo updates or starts again just as a turn ends. It could be stopped, and stay shown as running.
- Saving is lighter on the disk: folders that haven’t changed aren’t written out again with every save.
- Kuvo installs with one line in a terminal on Windows and the Mac too: `irm https://kuvo.run/install.ps1 | iex` in PowerShell, `curl -fsSL https://kuvo.run/install.sh | sh` on a Mac. It downloads Kuvo for your computer, checks it and opens it. On a Mac that has Kuvo already, it only opens it.
- Right after you sign in to Codex, its models are in the model picker. The list could stay empty when Kuvo looked at what it knew of them while Codex was still listing them.
- A command that fails after printing a lot no longer loses its error in Claude Code: the agent gets the end of what it printed too, where the error is. If you set your own limit for what commands print, that stays. The files with long outputs and answers stay for a week, 200 MB at most, and a conversation reads its own without asking you.
- In a bot’s chat each thing it writes is a message of its own, with its face and its time above it, also while it works. A picture stands with the words it came with, and **Copy** and **Quote** take just that message. Everything a bot says in a turn you began stays: short remarks along the way used to go once the answer came.
- “Conversation summarized” shows in a bot’s chat only when you asked for the summary.
- Nothing of a chat shows through at the round corners of the message box, or of what waits over it.
- A picture you sent shows sharp on its small tile, and a chat with many of them opens faster: the whole picture is only read when you open it.
- Above the message box of a bot only your own messages wait. What its sessions tell it still reaches it, without a line there. A paused queue still says so, with **Resume**.
- What’s New is a page beside your sidebar now, with every version since 0.8.0, newest first. After an update that moves things it opens once, when you start Kuvo, and each thing that moved opens its new place. After a smaller one a note says what’s new for a few seconds, and after fixes alone nothing shows. It works offline, marks the version you had when you skipped a few, and says which of your computers hasn’t updated yet. It’s in **⋯** › Help, and the update card and Help no longer list changes of their own.
- If Kuvo can’t get an update from GitHub, it looks for it at a second address of Kuvo’s own. Every update is checked as before, wherever it comes from.
- Kuvo gets its updates also on a network that uses its own certificates, such as a company’s, if your computer trusts them.
- Just after Kuvo starts, what you change on another computer (its Marketplace, Library, archived conversations or waiting messages) works right away. It could fail because the Work Queue was still starting. Work Queue items, search and changes wait a moment for it too, and items named in a chat always get their links.
- A group chat with thousands of messages opens on your other computers too. It said its computer couldn’t be reached. Following one there also takes far less data.
- Your computers send each other far less when a bot or an agent begins or ends a turn: only what changed, in one message. A message in a group chat that’s open on another computer takes about 6 KB where it took 30.
- Your other computers list all conversations of a computer that has very many. From about 19,000 on they kept showing an old list, and a computer you added showed none. One on an earlier Kuvo shows the newest ones until it’s updated.
- Kuvo clears its old copies of your OpenCode conversations once it has checked, message by message, that they’re all in OpenCode’s own database. It can hand back more than a gigabyte. Your own OpenCode isn’t touched.
- Conversations from before Kuvo’s faster way of saving them move over by themselves, quietly and a few at a time, and their old copies go once every message is checked. On a computer with many of them that frees hundreds of megabytes, and an old conversation opens at once.
- What a bot is due to do starts on time also when another bot is being deleted at that moment. It could start up to a minute late.
- A bot you deleted from another computer while its own was asleep or off no longer does what came due there in the moment before the two are connected again. And what came due while a computer slept starts as soon as it wakes.
- Kuvo no longer sends which sites its browser opens, only how many pages it opened in a day. **What Kuvo sends**, in **Settings › General**, now opens the page that lists everything.
- A skill with a file name that Windows can't keep, or with two names that differ only in capital letters, is refused when you add it, and Kuvo says which file it is. Skills you already have stay as they are.
- The Marketplace list can grow much longer, and an entry this version can't read is left out by itself.
- If Kuvo can't read this app's settings file, it keeps that file beside the new one instead of writing over it.
- Insights in a narrow window shows its cost, tokens and cache figures whole, and gives names the room. How much they changed and how many sessions there were now stand below them.
- Usage from your other computers comes when you look at it, and Insights says **Updating…** until it’s all there. For a computer that’s offline it shows the last numbers and says from when they are.
- Only a computer you approved can join your computers. Your main computer now checks that itself, also when a computer that hasn’t updated yet made the code. If it refuses one, update Kuvo on the computer that showed the code and get a new code there.
- A Linux computer you had already worked on joins with the number you compared in **Add a Computer**. It used to join with another key than the one you approved.
- A change to the Work Queue saves sooner on a very busy computer: it no longer waits behind another change that’s itself waiting for the computer.
- The Work Queue is saved more safely and with less work for your disk. A change to an item, with its links and history, is saved whole or not at all, even if your computer goes off in the middle of it, and it’s never made twice.
- Your computers send each other far less about the Work Queue. For a change goes only what changed, however long the item’s history is and however many items there are, and only to computers that are there. One that was away gets what it missed instead of the whole list.
- If your main computer is put back from a backup, what was changed in the Work Queue since then comes back from your other computers. Before, it was gone on them too. If a new item got the number of one that comes back, the one made first keeps it and the other gets a new one. A number an item has is never given to another.
- An agent's import into the Work Queue isn't made twice, and keeps every item, also where Kuvo stopped in the middle of it or two items ask for the same number.
- An item shows In progress while a session on it works and Needs you while it asks, without being changed for it: its history has only what you and your agents did, and your computers send nothing for it.
- What a session asks the bot or session that started it no longer asks you too. You see it, and hear of it once, when its starter gives it to you, ends its turn without an answer, or can’t run. In the session itself you can always see and answer it.
- A bot’s work can be read again while the bot itself is at work.
- The skills of a bot you bring over from another app work with every coding agent, stay that bot’s own and move with it.
- What waits over the message box is one block now: a folded question is its first line, and your waiting messages follow, all with the same height and edges.
- A question never takes more than about half the chat. A long one scrolls inside its card, and its choices and buttons stay in sight.
- A message you send just as Kuvo restarts or updates is no longer lost. Before, it could stand in the conversation without your agent ever getting it. Where Kuvo can’t tell whether the agent has it, it waits in the queue as not confirmed.
- A session that the agent leading it stops and resumes at once goes on. Before, its queue could end up paused with nobody having paused it, and what was sent there waited.
- A paused queue shows every message that waits in it, also a wake-up. Before, a wake-up waited there without a word.
- The temporary files your coding agents leave in Kuvo's folder go once nothing in them has changed for two weeks. What a running agent uses, a session works in, or holds a Git repository stays.
- Insights moves to its smaller file also on a computer that's never quiet, such as one at work all day or in touch with another. It can hand back hundreds of megabytes, and no usage is lost.
- While you set Kuvo up, installs and sign-ins go on when you look at another step, continue or restart the app. An agent being installed says so everywhere, also in Settings, and only its **Cancel** stops it.
- Allowing Kuvo Helper on a Mac is simpler: **Open System Settings** puts Kuvo Helper in the list, you switch it on there, and Kuvo says **Allowed** by itself. There’s no icon to drag any more. It’s in the list too where someone else on the same Mac uses Kuvo.
- On a Mac, choosing **Quit & Reopen** after you allow Kuvo Helper something no longer stops what your agents are doing.
- On a Mac, Kuvo starts again after you deleted the app, its folder or both by hand, also while part of it was still running. If something stops it from setting up, it says what to do in plain words.
- When an agent runs an `opencode` command, OpenCode no longer takes up the conversations Kuvo is running, which could run their commands twice.
- Commands, MCP servers and formatters that an OpenCode session starts no longer get the key to Kuvo’s tools.
- A session with OpenCode no longer shows as working for hours on a command that never ran. What OpenCode asks before it runs a command always reaches you, also when it goes on by itself after a command it left running, and your messages no longer wait behind it unseen.
- Kuvo tells you about a session whose agent has gone quiet also while a command it left running still runs, and about a command an OpenCode session waits on that never started.
- Searching your conversations answers in about a second also the first time, instead of taking minutes with thousands of them. While a computer is still reading its conversations the search says so, and shows what it finds as it goes. A deleted conversation’s words are gone from what the search keeps right away.
- **Remove Kuvo from this Mac** stands at the foot of each computer’s page in Settings, also on your only computer, and searching Settings for “uninstall” finds it. You choose to keep your sessions and bots or to delete everything; nothing of Kuvo runs or starts by itself after, and on a Mac the app goes to the Trash as the last step.
- Move the Kuvo app to the Trash and Kuvo stops on that Mac too, and no longer starts at login. Your sessions and bots stay: install Kuvo again, open it, and they’re back.
- Your bots and sessions can ask each other for anything within a bot’s job, and it’s done without asking you first. **Takes work from** on a bot’s page is gone. A bot still asks you before anything destructive, paid, involving secrets or reaching outside, and only you can change its job.
- When a bot changes its job, its chat says in one line what changed. Press it to read the whole job beside the chat with the changes marked, and **Undo** there or on the line puts it back. Bots now change just the words that need it and leave the rest of the job as you wrote it.
- Kuvo no longer keeps a processor core busy on a computer with many old worktrees.
- On Linux, Kuvo no longer keeps processor cores busy reading your accounts over and over.
- Kuvo no longer leaves dozens of small `kuvo-box` processes behind: a folder where nothing has happened for five minutes is let go in OpenCode, which frees its memory too, and is back with your next message.
- On a Mac, Kuvo waits for the disk far less while your agents work.
- When one of your computers doesn’t answer, an agent that lists its sessions gets the others within seconds, with what that computer last told.
- Something slow that one computer does for another, such as making a new checkout, no longer holds up the lists and answers between them.
- A bot that has started thousands of sessions lists them at once, instead of holding up its turn for minutes.
- A bot hears the end of what its sessions do. When a command a session left running ends, the bot gets what the session says about it, once, also after Kuvo restarted in between, and also when the session goes on by itself later. What you talk about with that session yourself stays between you two.
- A session’s report that couldn’t reach its bot for over a week isn’t sent any more, so an update or a computer that comes back no longer brings weeks-old reports. One that comes late says how long ago it was.
- In Marketplace, turn a connected service off and on for one computer from its **⋯** menu. It stays signed in, and the list says it’s off and where. An agent asked to turn one off keeps it signed in too.
- **⌘K** (Ctrl+K on Windows and Linux) opens one search for everything, from anywhere: bots, group chats, sessions, archived ones too, Work Queue items by their words or their number, and places, also inside Settings. With nothing typed it shows what waits on you on any of your computers, and where you were last. A computer that isn’t answering is named at the bottom. It replaces ⇧⌘F, which searched the sidebar.
- What Kuvo suggests you write next now follows the last thing the agent said to you, also when a report or a wake-up led to it. It stays while the agent works on and other messages wait, until you answer or it tells you something new. In the chat of a bot that leads sessions there was hardly ever one.
- No two of your computers go by the same name any more. One that joins with a name another has gets a number, like “Sandbox 2” or “MacBook Pro 2”, everywhere you see it, and so do doubles you have now. Rename a computer to a name that’s in use and Kuvo says so at the field.
- In Settings › Sessions, pick how hard the model for subagents and the one that suggests what to write next think, right in the model picker. Suggestions stay at the least until you pick another, and the row says so. You can turn suggestions off again there too.
- Pin the bots and group chats you use most: right-click one and choose **Pin**, or drag it to the top. Up to nine stand there as big faces, the same on all your computers, and ⌘1 to ⌘9 open them (Alt+1 to Alt+9 on Windows and Linux).
- One sidebar for everything: your bots and group chats, your sessions under them, and the Work Queue and your plans’ usage at its foot. Library, Marketplace, Insights and Help are behind **⋯** there. Drag it narrow and it shows only faces, or hide it with ⌘B: a dot on its button says when something waits for you. Tab and the arrow keys take you through it. Everything has its place there, so **Show in Sidebar** is gone from Settings.
- Sessions your bots start no longer fill your list. One line under each project says how many there are and opens them all, and one that needs you still stands at the top.
- In the Work Queue, labels are in the **Filter** menu, and you change them from the **⋯** menu.
- The Bots list has no headings any more and nothing in it moves while bots work. Your bots come first, then your group chats, the newest on top. Each bot names its computer once your bots live on more than one, and a face says who it is, where it runs and what it said last when you point at it.
- A group chat with one bot and sessions shows the sessions’ logos too, in the sidebar, in **⌘K** and in its title. Faces and words stand on the same lines all the way down the chat.
- A group chat’s picture shows up to four of its members instead of two: its leader large, the others small beside it, and “+5” when there are more. Sessions’ logos are no longer larger than the bots next to them. It’s the same in the sidebar, pinned, in **⌘K** and in its title.
- When an agent proposes a bot that would run on another of your computers, the card says so at once: “Runs on Lab”. It was behind Details before.
- **+** in the sidebar makes everything new: a session, a bot, a group chat, or a project from a folder.
- Where a new session starts is one list of every project on all your computers. Pick one and the session runs on its computer. Type to find one by name, and add one with **New Project…** right there: it’s picked as soon as it’s made.
- Settings › Permissions is one page for all your computers. Choose how new sessions start, Full Access too, and let one computer be different.
- In Settings › Permissions you can name a command, a file or a website and say never ask, always ask or never allow. It holds in every session, in Full Access too, and the row names the agents it can’t hold for.
- **Asked Most This Week** in Settings › Permissions shows what your agents asked you about most, on all your computers. **Stop Asking** ends it for every session, with **Undo** beside it. The counts stay on your computers.
- **Never ask** for a command in Settings › Permissions also holds where an agent runs it from another folder or together with other commands you never want to be asked about, as in `cd site && npm test`.
- In Settings › Permissions, **Always ask** now counts over a wider or crossing **Never ask**. With “always ask” for `*--force*` and “never ask” for `git push *`, a forced push asks. A **Never ask** for a part of what’s always asked, like `git push origin *` within `git push *`, still holds, and **Never allow** counts over both. What an older version asked you about, this one asks about too.
- A folder you no longer allow in Settings › Permissions is asked about again in the sessions you already have too. It used to stay allowed there.
- A rule for a file or folder now holds whether an agent asks for it by its full path or by its path in the project, and with OpenCode for what it reads too.
- Settings › Sessions has what every session goes by, on all your computers: one text of instructions for every coding agent, what new sessions start with, and what happens while you work. Your subagents are a page behind it.
- What you choose for all your computers no longer comes undone when another computer changes something at the same moment, or when Kuvo stops halfway.
- What you type in Settings and couldn’t be saved stays in its field, also when you leave the page and come back.
- **Archive sessions nobody used** is one choice: never, or after 7, 14, 30 or 90 days, and sooner once their pull request is merged.
- Archived sessions can be found again, whether you archived them or Kuvo did. The search finds them by name and by what was said in them, marked Archived, and **Archived** at the end of the sessions list opens them all. Writing in an archived session brings it back by itself, and archiving one offers **Undo**.
- Ask an agent in any chat to change how the app looks, sounds and notifies: light or dark, themes, text size, the key that sends. It's done at once where you are, with a line in the chat and **Undo**.
- Agents can change the settings of your other computers too, and tidy up there: “Delete the old downloads on Lab”. Deleting still asks you first, on a card in the chat you're in.
- When an agent changes several things after one request, their lines stand together in the chat.
- Whether agents use the Work Queue is now in the Work Queue’s own ⋯ menu.
- If the file with a computer’s settings is damaged, Settings says so once, in plain words, and opens the file for you.
- Settings › General is one short page. Light or dark, themes and text size are there now, with your time zone, the browser’s search engine and anonymous usage. Appearance, Keyboard and Privacy are no longer pages of their own.
- Settings › Kuvo Account says in one card what you pay for, what it costs and when it renews, and what to do when a payment didn’t go through. Signing out asks first.
- Add a Computer shows its code at once and renews it while the page is open. Type it on the other computer, compare one number and press Allow. When the computer has joined, its page opens. Adding one over SSH from Settings is gone: on a server, run the command shown beside the code.
- A computer with a code of its own on screen can join your other computers without waiting for that code to run out.
- Every keyboard shortcut is in Help › Keyboard Shortcuts, with a search. Settings’ search finds it too.
- The side panel of a new session opens on the tab you last had open, so there’s no setting for it any more.
- Time zones are named by their city, in order of name.
- Settings › Notifications is a short list of switches: a session finishes, a session needs you, a bot or group chat writes, a plan is almost used up. If macOS doesn’t let Kuvo notify you, the page says so and opens the place to allow it.
- Kuvo now notifies you while it’s in front too, except about the session or chat you’re looking at. The bell lists everything it did before, whatever you switch off.
- An open Accounts tab no longer starts looking up your Codex sign-in again and again while the first look is still waiting, as when macOS asks you about the Keychain.
- After an update or a restart, every bot is told what’s new for it. One the app was just listing could be passed over until the next start.
- A chat or side chat moved to another computer is listed there by when it was last used, not by when it was made.
- Labels added or changed on two computers at the same moment are both kept. The later one used to be refused.
- A message sent from a computer still on a much older beta reaches a conversation on an updated one again. It used to wait there until that computer had updated too.
- After losing its connection for a moment, a computer says it’s checking your Marketplace list until the main computer has confirmed it, instead of showing the old one as confirmed.
- A computer on its own that should get Chief as Kuvo starts now always does. Now and then it stayed without Chief until a later start.
- Picking a mode in a session changes only that session. New ones keep starting as you chose in Settings.
- A file or picture you attach in a group chat can be opened by every bot and session in it, also on your other computers. One that’s off gets it when it’s back. If someone can’t open a file, the chat says who, which file and why.
- On a computer with many worktrees, a renamed, pinned, archived or deleted session no longer takes a second or more to change in the lists now and then. A worktree you’re done with leaves the list sooner after you delete its last session.
- Cursor is now called Grok Build, with Grok’s logo, everywhere in Kuvo. It’s the same agent: your sign-in, settings, bots and conversations go on as they were, and searching for “cursor” still finds it.
- Kuvo no longer runs Grok’s separate command line, which Grok Build replaces. Your old Grok conversations stay to read: choose another model to go on with one. Bots and defaults set to Grok ask for another model too. Past Grok usage stays in your totals, and the `grok` program and its sign-in on your computer aren’t touched. Grok models through OpenCode work as before.
- Bots keep a more useful memory: what they’d get wrong without it, not a log of what was said. When a bot’s memory has grown long, Kuvo asks the bot to tidy it along with its next message, and keeps a copy of it as it was first.
- An agent that uses one of Kuvo’s tools twice in a row for the same thing is no longer refused the second time.
- Agents fill their context more slowly. Bots on Claude Code start with about 5,000 tokens less, all agents are told to print only what they need, and when Kuvo’s instructions change, what no longer holds is named instead of repeated.
- An agent can ask you to save a key, sign-in, file or note in your Vault without getting to use it. Its card says what, under which name and why; you paste it there, and the agent only hears that it’s saved.
- Your answer to an agent’s Vault request is no longer lost, nor its request refused, when Kuvo happens to start a program at that moment.
- Adding a Vault item just after joining a setup no longer stalls while the computers exchange their lists.
- Changing a setting here no longer briefly credits another computer or offers to undo its earlier change.
- If adding a computer stops and you start work there, retrying now keeps that work in its own setup.
- After a limit reset is used, in Kuvo or outside it, every computer shows how many are left together with the new limits. Kuvo counts again as soon as a limit starts over early and when you refresh, and doesn’t offer Use a Reset until it has.
- A bot’s face now shows only what the bot itself is doing. While only its sessions work, it rests, and “1 at work” with the green dot says so. A session that needs you still shows on its bot.
- A dash, accented letter or emoji near a colon no longer stops a Codex reply. If Kuvo stops reading a reply, your next message can continue the same conversation.
- If Kuvo restarts as Codex accepts an answer, the question and your answer stay together in the conversation.
- Agents now know whether you’re at one of your computers, away since when, or that Kuvo can’t tell. While you’re away they carry on with what doesn’t need you and collect their questions. An agent can also ask to be woken once when you’re back, shown among its wake-ups as “When you’re back”. Kuvo looks only at when a computer was last used and whether it’s locked, never at which app you use or what for, and that stays between your own computers.
- If adding a Linux computer stops during sign-in, Kuvo can clean up the keys it copied there.
- On Linux, Kuvo now notices when a session arrives with its whole folder and marks its worktree in use.
- Help › Keyboard Shortcuts lists the right and left arrow shortcuts for showing and hiding sub-sessions in the sidebar.
- Vault has its own page in Settings. You can add an item while activity from another computer is still loading. If that computer disconnects, its activity loads when it returns. Settings keeps what’s ready on screen and fills in the rest as it arrives.
- Many messages waiting for a computer that's off no longer keep you from sending to your other computers.

- Updating a project copied from another computer no longer replaces your own files there, like a local `.env` that a new commit starts to track. The copy stays as it was, says which file is in the way, and updates once you’ve moved it and try again.
- A file you delete on one computer without committing that goes from the project’s copy on another computer too. It used to come back there.
- If Kuvo stops while it updates a project’s copy, it goes on with the update once it’s running again. A file of yours that can’t go back in its place by then is kept, and the conversation says where.
- An update of a project’s copy no longer replaces a submodule with something in it, or settings of your own in a file you told Git not to look at. The copy says what’s in the way.
- On Linux, quitting Kuvo now stops the remaining agents even when one exits just as Kuvo asks it to stop.
- A message an agent on another computer sends to a session whose agent is only starting is no longer refused because that agent hasn’t said anything yet. Several sent right after each other all arrive, in order.
- When Kuvo starts and can’t read a session’s saved queue, only what waits in that queue stays put. A message it wasn’t sure an agent took is still settled, and a wake-up that came due goes as soon as the queue can be read again.
- On Linux, background services with extra permissions no longer prevent Kuvo from deleting browser downloads or clearing expired recovery copies.
- On Linux, a background service with extra permissions no longer prevents Kuvo from putting away or removing unused worktrees.
- A session that has sub-sessions shows an arrow when you point at it in the sessions list. Press it, or use → and ←, to see its subagents, side chats, and the sessions and reviews it started, whichever of your computers they’re on. A session it started in the same project no longer has a row of its own beside it, unless you pin it. While it’s folded, its own dot tells you when one of them is working, waiting on you or has a new reply. Chats have it too.
- A message you send while an agent works now stands where the agent read it. What it was still writing stays above your message, and the answer comes below it. Your message used to land in the middle, with the end of the earlier work under it as if that were the answer.
- Undo, and editing a message you sent while an agent worked, now takes back only what the agent changed after it read that message. It used to take back everything since you sent it. Where Kuvo can’t tell what the files were by then, it says so and leaves them alone.
- Undo, and editing a message, no longer touches files you changed yourself. A file you saved while the agent was thinking or waiting for you, or changed after it was done, stays as it is. Redo doesn’t touch what you changed since the Undo either. Only a file you save while the agent runs a command, or that the agent changes after you in the same turn, can still go back, as Kuvo can’t tell the two apart.
- A message an agent took just before it stopped, reached a limit or Kuvo restarted is no longer skipped: its next turn gets it. The same goes for a message to a Codex subagent.
- When an agent reads a message you sent while it worked, the line that says what it’s doing starts over with that message: it no longer shows words, steps or time from the work before.
- What Kuvo or another agent sends to a conversation never shows as your own message, also not for a moment while it’s on its way: it’s one line from whoever sent it.
- A bot’s chat reads as a conversation now: what you say, what you asked for, and what needs you. Each message starts at the bot’s face, with its time, Copy and Quote under it. While a bot works, one line says what it’s doing. Its steps and what it does by itself no longer fill the chat. Sessions keep their steps.
- What a bot does by itself reaches you only when it’s for you: a result, a problem, a question, a file or picture, or a failure with its reason. The rest gives no message, dot or notification. When it starts work, it says so in one sentence and comes back when there’s something worth knowing. This goes for what’s in its chat already too.
- What a bot says on the way to its answer no longer stays in its chat, unless it’s long, a list or a table. Its first words after a message you send while it works stay right under that message.
- A session that waits for its own command, like a long test run, no longer wakes the bot that started it until the command ends. A bot is told anyway when it takes unusually long, and at once when something fails or asks.
- A bot’s messages notify you by themselves, up to 3 an hour and 12 a day for what it does on its own. Answers to you and what needs you always do. Bots no longer have a separate way to send you a notification.
- A group chat is one line in the chat of each bot that takes part, where it began. The line says what goes on there now, and opens it. If you asked for the group chat in a bot’s chat, that bot tells you the result there as its own message.
- A bot’s Activity shows its sessions in groups: what needs you, what failed, what ended since your last visit on any computer, and what’s working. Earlier ones come with Show Older, and the search looks through all of them.
- A group chat says what the bot or session it waits for is doing, on any of your computers. If that one needs your permission or an answer, the same card as in its own chat is right there over the message box. It used to say “no reply yet”.
- Sessions made for a group chat no longer fill your list of sessions. Press a face or a name in the group chat to open that one; search still finds them. If one needs you, its group chat’s row says so.
- Work from a group chat no longer waits for you when it can’t start. If a computer stays off for half an hour, a bot or conversation is gone or can’t take it, or someone declines, the leader gives that part to another member, does it itself or lets it wait. No part is ever done twice, and its row says what happened, like “Given to Mira, lab was off”.
- When you ask a bot for something and it opens a group chat, the work that belongs to what you asked now starts by itself, on any of your computers. Whoever does a part reads your own words with it and can say it isn’t what you asked for. You’re still asked when it goes further, and before anything is deleted, paid for, sent or published. Stopping the chat, or taking back the item or job it came from, stops what hasn’t begun. Once what you asked for is done, more work needs something new from you.
- The bot you asked for a group chat follows its work to the end. Once every part is over, however much later, it tells you in its own chat what was done, and what wasn’t and why. In a group chat you made yourself, you hear it there.
- Your message also starts a new part of the chat: what the agent did before it folds into its own steps line, and what it does after goes into the next.
- A message sent to Grok Build during a long step is no longer sent twice.
- If Kuvo can’t read a saved conversation, opening it no longer says it’s gone. Other conversations can still be found or confirmed missing.
- A group chat now waits for a bot or session to start answering. It could close or skip a member while their turn was still starting.
- Storage lists your worktrees while Kuvo checks which ones can be put away. If it can’t check their sessions, every worktree stays in place.
- While an agent works, the line under its chat now says what it’s doing in plain words, like “Running the tests”, “Reading Settings.tsx” or “Waiting for a subagent: Check the relay”, for every agent. Once a step is done, it says what was done (“Ran the tests”) and stays there while the agent thinks. A step that failed says so. A time shows from 10 seconds on.
- The bot’s face, or the agent’s logo, now nods once each time a step finishes. It no longer moves all the time. The face looks at the words while something runs, up while it thinks, and at you when it needs your answer. With Reduce Motion, only the words change.
- Group chats show only the kind of work on their own turn, such as “Reading files”. Names, commands and descriptions stay in the speaker’s chat, where the line also hides anything that looks like a credential.
- A group chat’s result is now its leader’s last message, like every other: the conclusion first, then what happens now, then what’s yours to decide. The card with its headings is gone.
- Group chats stay open. After a result, a stop or an answer you can write again, and the chat goes on from what it knows. A later result comes under the first one, and both stay.
- A group chat waits for whoever was asked, however long it takes, also while their computer is away. It used to skip them after 10 minutes. If you write meanwhile, they keep their turn and yours is next, and everyone you mention answers.
- A group chat’s leader can’t write a result anymore while someone it needs wasn’t asked, a check still runs, or an objection has no answer. If someone doesn’t answer, the result says who is missing.
- What a group chat’s result leaves to you is now asked over the message box, like any question: with what the bots suggest, or in your own words. Then it asks whether to hand out the work. Answer whenever you like. The result shows your answer, and the group hears it.
- A group chat says who it waits for, since when and why, like a computer that’s offline or a usage limit. **Go On Without It** goes on without them. If the leader is missing, you choose who leads from here. In the list, a chat that only waits has no green dot.
- What a group chat asks you is in the bell too, on every computer, also after you’ve left the chat. It opens the chat, and goes from every bell once it’s answered.
- Whoever you mention in a group chat’s first message now answers first, before the leader plans.
- A group chat hears how work went that stopped at a usage limit, once Kuvo has gone on with it. It used to call it failed right away and drop the work after it.
- Work you hand out in a group chat waits for a computer that’s away and starts once it’s back. It could be called off after 15 seconds, or be shown as declined and still get done.
- Work a group chat’s leader may start itself now also starts when it waited hours for something else. It could be declined with “This assignment needs your go-ahead.”
- In a group chat, bots and sessions can start sessions and write to each other as in any other chat, and hand on work from what you asked for, from their own job or from an open Work Queue item without asking you again. It used to be stopped with “Use the exact task from the user, your job or an assigned Work Queue item”.
- After you stop a group chat, a message you sent before that and that was still on its way no longer starts it again. You’re told it wasn’t sent.
- A group chat where nobody answers no longer goes on by itself: after five tries in a row it waits for you.
- If a group chat’s leader writes the result while someone it asked is still joining, the chat says it went on without them.
- In a bot’s own chat, a group chat’s turn now says which group chat it’s for and gives no unread dot. The bot you asked tells you the group’s result there, once.
- On a computer with many sessions, Kuvo no longer reads all of them again and again for Usage Insights. That kept one to two cores busy all day and slowed the whole computer. Each session is now read once after it changes. After this update, many of them are read one more time.
- Kuvo connects sooner after it starts on a Mac whose disk is busy. It used to wait for macOS to start watching each of its folders, 20 seconds and more at times.
- A new list of model prices no longer makes Kuvo work out the cost of your whole usage history again. With a long history that kept a core busy for up to a minute, twice an hour. Now only the usage of models whose price changed is priced again.
- The steps of a reply, like “12 steps”, now open right above the line you press, and that line stays where it is. They used to open further up, between the paragraphs, and push the line out of view. A quiet line says what the agent wrote before each run of steps. A long turn shows its latest 20 steps first, with **Show 39 earlier steps** above them. You can open them with the keyboard too.
- Kuvo makes room by itself. A session’s worktree that nobody used for 14 days is put away, or sooner when your disk is almost full. Your commits, changes, new files and settings files like `.env` are kept, and it all comes back as it was when the session goes on. Only installed packages and build output don’t come back. One that’s in use is never touched.
- Kuvo no longer keeps two more copies of every message and picture you sent. The ones it had go by themselves, a few at a time.
- **Storage** in Settings is one page now: how much is free, what Kuvo takes, the worktrees you’re done with and those still in use, old sessions and downloads, each with what it frees. Worktrees moved here from Projects. If one can’t be put away, it says why.
- A worktree Kuvo put away is kept for a week after its session was deleted, unless you agreed that it goes too. Put it back from **Storage** in Settings.
- A computer’s page in Settings shows what matters first: what macOS still blocks and how to allow it, how much is free, whether it stays awake while agents work, and whether your other computers can start work on it. Under its name it says what’s running there, and **Rename…** and **Remove…** are in the **…** menu beside it. When a computer is away, its page says since when. **Reset to Defaults**, **Restart** and **Stop Kuvo** are gone.
- Your default model, the model for subagents, how sessions think, what agents may do, branch prefix, instructions for commits and pull requests, and the browser’s search engine and saved sign-ins now count on every computer. Change one anywhere: the others say who changed it, with **Undo**. Your main computer’s choices count at first, and a computer that had others says so once, with what they were and a way to use them everywhere. How sessions start stays each computer’s own.
- **Accounts** in Settings shows the accounts of all your computers on one page, each once. It says where one is signed out, with **Sign In…** right there, and where one is missing. Sign out everywhere at once, or add an account and pick which computer signs in first. A computer that isn’t answering shows its accounts as they were, and since when.
- **Updates** in Settings is one page for all your computers. It says which have the newest Kuvo, why one couldn’t get it and when it tries next, with **Try Again**, and **Check Now** looks at once on all of them. You choose once, for every computer, whether Kuvo gets betas and whether coding agents update by themselves, with early versions too, or when you say so. If you had this set differently per computer, your main computer’s choice counts now, and the page says where that changed something.
- Coding agents set to update **by themselves** now all do: Kuvo installs the new version of one that only updates in a terminal, like Codex. What’s running finishes on the old version. If you have to update one yourself, **Updates** in Settings says so.
- If a computer can’t use the model you picked, Settings says so, and sessions there start with the model Kuvo picks instead of an error.
- While a computer is away you can still change whether it stays awake for agents and whether other computers may start work on it. It counts once that computer is back.
- On a Mac with a battery, **Keep awake while agents work** is one choice: Off, When plugged in or Always.
- If Kuvo stops responding on a computer, it’s started again by itself after two minutes, and your agents go on where they were. One that’s only slow is left alone, and so is one that’s bringing your data over to a new version: the app says so. If starting again doesn’t help on this Mac, the app says so and offers **Restart Kuvo**.
- Deleting a session whose worktree was put away says if that also deletes changes or commits that are nowhere else. It also names files that only that worktree has because Git ignores them, like `.env` or your notes. A branch is never deleted.
- Signing in to GitHub Copilot, and to OpenCode’s other providers that use a browser page, works again. It used to stop with “The sign-in’s status couldn’t be read.”, taking the code away, or not start at all when OpenCode had just been opened. The code now stays until you’re signed in, and the sign-in finishes even if you quit the app meanwhile.
- Everything that asks you something now uses one card: commands to allow, questions, Vault items, sign-in codes, integration forms and new skills. The message box always stays under it, so you can keep writing. A card opens once when it arrives and never takes the keyboard. Writing, Esc or its arrow folds it to one line, and several share that line. A yellow dot says when an agent can’t go on without you. **Shift+Tab** goes from the message box to the card.
- A card now shows who asks, with the bot’s face or the agent’s logo, and quotes the agent’s reason if it gave one. If your answer doesn’t get through, the card says why in plain words and offers **Try Again**. While a computer is away, its card says so, and you can answer once it’s back. If something is answered elsewhere while you’re on its card, the card stays until you close it.
- When a website sends you a code, or needs a step only you can do, the agent’s request now shows as a card in its chat. It used to go unseen in most cases, and the agent waited up to 15 minutes for nothing.
- In a group chat, everything the bots ask you is one card with “1 of 2” instead of a pile. What a bot is waiting for comes first.
- What you answer now lands at the end of the chat. Your answer to a question is a message of yours, and **Change** lets you pick another choice later: the old answer stays, and the agent goes on from the new one. Where it was asked keeps a line that shows your answer.
- A step you were asked about says what you answered, like “You allowed it once”. A project, a limit reset or a Vault request leaves a line, and **Open** starts a session in a project you said yes to.
- When an agent wants to use something from your Vault and you’re not there, it now waits a minute and then goes on with other work. The card stays until you answer, also after a restart, and your answer wakes the agent. Before, a bot waited up to 15 minutes, and in other chats the card was gone once the agent stopped.
- If a session your agent started waits on you for a minute, its question also shows in the chat that started it, with where it comes from and a way there.
- In a group chat, how the work is split is asked on the card over the message box too. **Start** hands it out, and the split stays in the chat with how each part goes.
- After an answer, the next card takes no click for a moment, so a double click can’t answer both.
- **Needs You** and the yellow mark are now only for chats where work depends on your answer. A skill or a setting an agent suggests shows in its chat and in the bell, and its notification makes no sound.
- A suggestion you leave ends after three days with a line in the chat, and **Show Again** brings it back. It doesn’t wake the agent.
- Deleting a chat or a bot now also takes away the cards it left open.
- A new skill’s card shows its text with headings and lists, the first lines at first. **Edit Text** lets you change it.
- An agent’s questions show together on one card instead of one page at a time. A question with one answer to pick is answered with one press. What you picked is kept until you answer, also after a restart.

- Open or close the steps under a reply and the line you pressed stays under the pointer. It used to jump out of view when you had scrolled up.
- Any agent can write a skill for you, or change one, from any chat: just ask. You get a card with its name, when it’s used and its text, or only what changes. Edit it right there, then choose **Add Skill** or **Save**. Nothing is saved before that. **Not Now** leaves a line in the chat with **Show Again**.
- Ask any agent which of your computers are on, what runs there, or since when one can’t be reached. Ask it to move a session to another computer and you get a card that says what goes along and what stays. Nothing moves before you say yes, in Full Access too. If it can’t move now, the agent says why.
- Ask any agent what you used today, this week or this month, what used most of your Claude limit, or what one session cost. It answers with the numbers from Insights, by agent, model, bot and session, and says where a provider gives none. Insights opened from one account’s usage circle now shows that account’s usage too, instead of none.
- Ask any agent why a session or bot failed or stopped. It says when, what it ran on, whether an error, a limit, a restart, sleep or you stopped it, what helps now, and what Kuvo’s log says about it.
- Ask any agent to report a problem with Kuvo to us. It writes what happened, and you get a card with everything that’s sent, with the last lines of Kuvo’s log, secrets taken out. Change it, clear the log lines, or don’t send it. Nothing goes out before you press **Send Report**, in Full Access too.
- Agents now explain how to add a Windows PC, a Mac or a Linux computer with a setup code. They used to know only the way over SSH.
- Ask Chief, or any agent, for a bot and it proposes one on a card: its face and name, the start of its job, when it works, and which account it uses. Click the name or the job to change it, or say in the chat what should be different: the same card comes back with the changes marked. **Create** makes the bot and it starts on its job right away. The card stays in the chat, follows its first work and shows the start of the result. No agent makes or deletes a bot without your yes. Ask for another name, job, personality or model, or to pause a bot, and it’s done at once: a line says each change, with its own **Undo**. If something changed it again since, the line says so.
- A bot’s Delete card waits for the computer it runs on. If the bot was renamed, you see its new name before deciding again.
- Ask for a team, and its bots come on one card with a line each. Untick the ones you don’t want, or click one to read and change all of it, then create the rest together. If one can’t be made, the card says which and **Try Again** makes only those.
- When you ask for something a bot could do by itself, a line under the answer may offer one: **Show Me** opens its card, and after **No, Thanks** it isn’t suggested again. That’s once a week at most, with no notification. **Suggest bots** in Settings › Sessions turns it off and hides open suggestions.
- **New Bot** is a new chat: say what the bot should do and press Return. It’s made, its chat opens and it starts on it, files and pasted pictures too. Leave the name out and it names itself. Its face is random: shuffle it, or press it to pick a color and shape. What you write stays until the bot is made.
- Cursor answers again on plans that run its models only with fixed settings, like Plus. Kuvo now sends every setting Cursor asks for, with the effort you picked, and offers only the efforts your plan runs. If your plan stops running an effort you picked, the conversation goes on at the model’s default and says so.
- When Cursor turns a model down, the conversation says so and asks you to pick another. It used to be taken for a used-up limit, and waited for a reset that never came.
- Cursor no longer repeats a finished answer again and again when its connection drops at the end of a turn.
- Marketplace now has four skills: **Fix a bug at its cause**, **First principles**, **Every interaction** and **Export bots to Kuvo**. The other eight ready-made skills are no longer listed; any you already installed keep working.
- A bot, or a session that started another one, now always gets that session’s final report. If a session reported while a build or a server it started was still running, everything it said later was lost to the one who started it. Now that comes once nothing is running any more, with all it said since the first report, also when you wrote to the session yourself in between or Kuvo restarted. If the session goes quiet for half an hour with something still running, what it said so far is sent then. A session that failed and went on later reports its result too. Reports also reach a bot or session on another of your computers.

- On a Mac you added to your setup with an earlier beta, agents and their commands could run two to four times slower after a restart, because macOS kept them on its slowest cores. They use all cores again, usually as soon as the Mac has updated, and otherwise the next time Kuvo starts there. An agent that’s already running speeds up the next time it starts.
- If Kuvo on your Mac stops and doesn’t come back by itself, the app says so and offers **Start Kuvo**. If it can’t start, you’ll see why and can try again.
- The same on Linux and Windows: if Kuvo stops while the app is open, **Start Kuvo** brings it back, and what you typed stays. Opening the app starts it too, and one that stops answering can be restarted.
- Once a bot had sent a reply, its page stayed on “Reading from …” if it lives on another computer, and lacked most of its sections if it lives on this one. Both open fully again once the bot’s computer has updated. If a page can’t be read, it now says why, offers **Try Again** and opens by itself as soon as it can.
- While Kuvo on your Mac isn’t running, Settings lists your other computers by name and says when it last checked them, instead of showing old states as current.
- The update menu shows a spinner only while a computer is downloading or installing an update. If a computer stays on an older version, you’ll see when it last checked and what it found. Choose **Check Now** to make it look again.
- When a computer whose Chief you’ve used joins your setup, that Chief is now named after its computer, like “Chief (Office PC)”, so there’s only one plain Chief. One kept earlier is renamed too. A name you gave it stays.
- Settings says the same as the update menu about each computer’s update. It shows a computer as updating only while that computer is downloading, preparing or switching.
- In the update menu, each computer stays on one line. A long name is shortened with “…”, and you can point at it to read all of it.
- A large Work Queue is much lighter on your computers: changing one item no longer looks through every item’s file. An open list also takes far less work for each change, on every computer it’s open on.
- The Work Queue’s Owner filter shows an item as soon as Kuvo knows which agent works on it on another computer. An open list could leave it out until something else changed.
- A computer that connects just as your main computer starts gets the Work Queue’s latest changes within seconds. Sometimes that took a minute.
- The model picker has a refresh button at the end of its search field. It asks that agent for its models and whether a newer version is out, and you can update it there. Point at it to see when the list was last checked, or press ⌘R (Ctrl+R on Windows and Linux). A line under the list shows only when there’s something to know or do. New models are marked **New**. It works for a session on another computer too.
- In the model picker, Antigravity’s own list no longer repeats “(Antigravity)” after every model.
- Accounts in Settings has **Check for Updates** for all your coding agents, and **Update All** when more than one has an update. An agent is only called up to date after it was really asked.
- Claude Code and Codex can use **Early Versions**: new models sooner, but they can have bugs. Turn them on in Accounts, or get just one from the model picker when it’s the only newer version. Kuvo keeps its own copy, so what you installed stays as it is, and **Go Back** returns to it at once.
- An agent you update outside Kuvo, in Terminal for example, is noticed right away, along with its new models.
- After an agent answers, the message box can suggest what you’d write next, in faint words. Press Tab or → to use it, Esc to put it away, or just write your own. It’s off until you pick a model for **Suggest what to write next** in Settings › Agents. Your recent messages go to that model, and each suggestion uses a little of its plan.
- The message box shows a model’s thinking level only when you picked one or Kuvo knows which one it uses, instead of “Default”.

- Ask an agent to see or change a setting, check your coding agents for updates, or say what fills your disk. It does what’s easy to put back, like your default model, time zone or branch prefix, and tells you what it was. It asks you on a card before anything that deletes, interrupts work or gives agents more power. Your passwords, signing in, and stopping or removing Kuvo stay yours alone, in Full Access too.
- On Windows, clock times are your PC’s own, summer time included. They used to be in UTC.
- On Windows, Alt+Tab, Alt+Esc and clicks with Alt held no longer open the app menu. Alt pressed alone and F10 still do.
- In Welcome, you can install and sign in to several accounts at once, each with its own **Cancel**. If one doesn’t work out, its row says why. On Windows, Kuvo finds a Codex that came with its desktop app instead of installing it again.
- Signing in to GitHub Copilot offers GitHub.com or GitHub Enterprise as a choice and asks for an address only for Enterprise. Other providers’ sign-ins do the same with theirs.
- **Join your setup** in Settings looks like the rest of Settings. The code is written in capitals and groups as you type or paste it.
- A signed-in account with a plan has its usage circle in place from the start. It’s empty until its first reading, and the others no longer move when one arrives.
- On Windows and Linux, Kuvo’s tray menu has **Quit Kuvo**. It closes the app and stops Kuvo on this computer until you open it again, and asks first if something would stop.

- **Bring Your Bots Over…** is under the **+** at the top of the sidebar. Marketplace no longer has a page for bots, as there are no ready-made ones yet.
- **Marketplace is one page with one field.** Paste whatever you have for a skill: a repository on GitHub, someone’s page there, a website that offers one, or a line that starts with `npx skills add`. Kuvo shows what it is and what’s inside before you add it. Where there are several, you tick the ones you want. It takes a service’s address or a command too, and words search what you have and what there is to add. A folder or a ZIP can be dropped on the page.
- **Yours** has everything you added, and what needs you to sign in or has an update comes first. **Browse** has what you can still add.
- When a skill’s folder is too large and its author offers a smaller ZIP, Kuvo takes the ZIP and says so.
- In Marketplace, a skill, an integration, an update and Recently Deleted each open as a page with a way back, not as a dialog. An integration’s page shows its sign-in, its address and which computers have it, and **Connect** opens the browser at once. After you add something, **Try It** starts a session with it. Only removing still asks first, and a skill you removed comes back with **Undo**.
- **From Your Other Agents…** in Marketplace is a page too: tick the skills you want, and each one says how it went.
- When GitHub takes no more requests for a while, Kuvo keeps your pasted link in **Yours** and looks again by itself, also after you leave the page or quit the app. Then it tells you what it found, and you decide. **Stop** ends it.
- **Browse** in Marketplace also lists collections of skills by others, like Anthropic’s, OpenAI’s and Vercel’s. Kuvo hasn’t checked them, and says so.
- **New Skill** in Marketplace opens a new session with “Write a skill for” typed: finish the sentence, and you get the skill on a card to read and change before you add it. **Change…** on a skill opens a chat with the skill as it is, to fix by hand or to tell an agent what should be different. The page for writing skills is gone. What you had begun there and not saved comes along once.
- Ask any agent to add a skill or connect a service: “Add the skills from this repository”, “Connect Linear”, “Add this MCP server”. A card in the chat shows exactly what would be added, and nothing is before you say yes. To sign in or give a key, the card takes you to Marketplace: the agent never sees either. Agents also turn skills and services off, update, restore and remove them for you, with **Undo** where it can be undone and a card where it can’t.
- A skill has the same name everywhere in Marketplace, on cards and in chats: “PR checklist”, not “pr-checklist” in one list and “PR checklist” in another.
- The chat behind a skill’s **Change…** is called after the skill from the start, not “New Session”.
- In narrow Marketplace rows, “Only on Studio” and similar notes are no longer cut off.
- Marketplace takes larger skills from GitHub: up to 2,000 files and 20 MB, the same as one from a folder. A computer that hasn’t updated yet keeps and uses them too.

- A session its bot stopped while it waited at a usage limit stays stopped when the limit resets, and its row says it’s stopped. **Stop All** stops the sessions waiting at a limit too. A message, or Resume, starts one again. A bot’s own schedule isn’t touched.
- An agent can move a session it started to another model, effort or account, also to another coding agent, and the session keeps its conversation, folder and queue. The conversation says who switched it.
- After Stop, choosing Steer on one of several waiting messages sends that one and then the others, in order. If the stopped answer was still ending, the others could stay stuck.
- With a usage cap set in Settings, a message sent or steered right after Stop starts the conversation again, as it does without a cap.
- What you hold while a conversation waits at a usage limit stays held after the reset and on another model, until you let it go.
- An agent can let a session go on that it stopped or whose turn failed, with what waited there in order. What you stopped, paused or held stays until you resume it.
- When you switch a conversation’s model while it works and the old model then hits its usage limit, it goes on at once on the new one. Before, it could wait for the old one’s reset.
- A bot that gets an information-only message from another bot can write back with a request or start a session in the same turn. Before, Kuvo refused nearly everything it tried to hand on, even your own go-ahead if such a message arrived meanwhile. “Takes work from” still decides whose messages a bot takes as work.
- Only you can change a bot’s job: it changes in a turn you wrote something in, never because of another bot’s message, a wake-up, a session’s report or a group chat’s task.
- When a session finishes, the bot that started it now reads the report right away. Before, the report sat in the chat for up to 45 seconds first. Scheduled wake-ups and watches still share a turn.
- When a bot wants to make a project or use a limit reset, its question now shows in the conversation and in your notifications. The bot keeps working and answering while you decide, also after a restart. If you haven’t picked a folder for new projects yet, you can choose it right there.
- In a bot’s memory, the notes stay on screen while one of them opens or saves. The technical lines agents keep at the top of a note are no longer shown, and saving leaves them as they are.
- A bot’s **Memory** is a page to read. Each note says what’s in it and when it last changed, newest first, and opens at once, several at a time. Press **Edit** to change one. If the bot changed it meanwhile, both changes are kept, or you pick which one stays. **⋯ › Remove Note** takes one away at once, and **Undo** brings it back with its line in the main notes. **Find a note** (⌘F) looks through all of them, their text too. A bot on another computer keeps its notes readable while that computer is away.
- A bot’s **Job** is a page to read too, with headings and lists, and says when it last changed. Press **Edit** to change it: only **Save** sends it to the bot. What you wrote and didn’t save stays, also after a restart, and **Cancel** can be undone. If the bot or Chief changed the job while you were editing, both changes are kept. Where they touch, you see what differs and choose which one stays.
- A bot’s **Work** tab starts with what waits for you and what it’s doing, then its latest sessions. **Show all** lists every session it ever had, a page at a time, also for a bot with thousands. Its Work Queue items are one line that opens the queue with only those, and you check the bots it takes work from in one menu. Its **Settings** are one plain list.
- When a bot’s computer is away, its page keeps showing what it last read and says since when it’s been offline, on every tab. A list that was empty says so as of then. A page that couldn’t be read says why and offers **Try Again**. If the bot lives on a sandbox that’s asleep, you can still edit its job and notes: **Save** wakes the sandbox and sends your change once it’s up.
- Headings in a text field with formatting are the size they have when you read them.
- In a group chat, an answer from a session with Antigravity no longer goes missing when several run on one computer. If an answer can’t be posted for any reason, the chat says so and why, the leader reads what was written, and it can ask that member again.
- A bot’s reply in a group chat no longer goes missing when you answer it, or give it a Vault item, while it’s still working.
- A question a bot asks in a group chat stays the group’s after the bot’s turn ends, and the group always says once it’s answered.
- **Activity** says what’s going on in one line each: who is at work and who waits on you, the longest command, the next wake-up, the newest file and picture, and how full the context is. Click a line for the whole list. An open card holds still: nothing moves under your pointer as sessions start and end.
- Activity counts every session and subagent that finished, not only the latest 60 or 100. Scroll to the end of the list to load older ones, and search looks through all your sessions. This works for a chat on another computer too.
- Sessions on a computer that can’t be reached stay in Activity as “away”, with when it was last seen, instead of disappearing as if they had finished.
- The dot on the Activity button turns amber when something waits on you.
- Cancelling a wake-up from Activity asks first, in its own row. Wake-ups are now only in Activity, no longer above the message box.
- The usage cards beside the sidebar are quieter and all alike: each limit is one row with its name, when it resets and how much is used, and one line at the foot says when that was read. Point at a limit’s bar to see or drag its pause; nothing moves while you do.
- Usage says when a limit is paused, when its account couldn’t be read, and which limits an account has before its first session.
- An OpenCode Go subscription you use with both a key and a website sign-in is listed once, in the usage cards and in the menu, and a pause on it holds for both.
- In Notifications, the reason an update failed is shown in full. An update that worked shows a check, and no longer says “Updated” twice.
- In the Work Queue, titles use the space their labels leave, and an item without a priority shows no mark. On an item’s page, choose **Reply** under a comment to open its reply box.
- A message an agent couldn’t deliver says so once, with one red icon.
- A bot’s main memory file is called **Main notes**, with its file name beside it. A bot’s row says what waits on you first, as its page does.
- Faint text is darker in Kuvo Light, so it’s easier to read. Marketplace and Insights have the same page colour as Settings.
- The cloud icon in the sidebar is the same size as the icons around it.
- Every dialog has its name at the top from the moment it opens, also while it’s loading or when something couldn’t be read. Dialogs with buttons close with **Cancel**, without a second × in the corner. Esc works as before.
- On a session’s card, every label fits on one line, and checks that are still running are grey instead of amber.
- In chats, bold, italic and struck-through text that starts or ends with a Work Queue number is formatted again, instead of showing its `**`, `*` or `~~` marks.

- In group chats, messages and the written result show bold text, lists, code, tables and links as other chats do. Copy across messages to keep the Markdown, or select text and choose **Quote** to reply to it.
- If a Mac update can’t read the keys Kuvo keeps in your Keychain, Kuvo goes back to the version you had by itself and says why in Settings. Your keys and conversations stay as they were.
- If the new Kuvo Helper can’t start after a Mac update, Kuvo goes back to the version you had by itself, and later updates still install.
- The sidebar’s **Group Chats** no longer lists computers it’s reconnecting to, checking or waiting to update. Where a group chat needs a sleeping sandbox, it says “Asleep on Sandbox”, as the sandbox’s bots do.
- Marks mean the same thing everywhere: a green dot is at work, an amber dot is waiting on you, and a blue dot is new. In the Work Queue, “In progress” is grey, with a green dot while someone works on the item.
- In the sessions list, sessions waiting on you stay at the top while you scroll. With many waiting, it shows three and “N more”. A pull request has colour only when you need to act on it, and titles line up under their project’s name.
- Group chats look like bots in the sidebar: two of their members’ faces, who said what last, and the same marks. The compact sidebar shows their marks too.
- Long replies are easier to read: headings step down in size more evenly, lines sit further apart, and your own messages stand out.

- Group chats show each session’s provider icon alongside bot faces and use the same progress line as other chats.

- Marketplace shows search in Bots only when there are ready-made bots to search. Only Skills suggests pasting a link.
- In Marketplace, a GitHub link to a skill in a folder like `.claude` or `.agent` now adds that skill. A link to a whole repository works too when it has only one skill, however many copies it keeps. If it has several, Kuvo asks for the link to one skill’s folder.
- Add a Skill in Marketplace also takes `owner/repo`, a GitHub link without `https://`, and a pasted `npx skills add` line with or without `--skill`. Kuvo only reads the line and never runs it.
- When GitHub limits how much a computer may ask, adding or updating a skill says in how many minutes you can try again. If you’re signed in to GitHub’s command line tool (`gh`) there, Kuvo asks with that sign-in, so the limit is much higher and your private repositories work too.
- Bring Your Bots Over scrolls past the last bot’s details while the action bar stays in place. Closing it returns you to where you started, including your place in Marketplace.
- Bots keep calm in lists: they breathe while they work, look up while they think and hop when they need you, for ten minutes at most. Point at one and it wakes up. On a bot’s own page they’re as lively as before, and finishing takes under three seconds instead of almost six.
- Idle bots no longer jump a little as they blink.
- Kuvo does far less work while your agents do theirs: a spinner beside a session, bot or project no longer makes the whole window redraw 60 times a second.
- One line at the end of a chat says what the agent is doing right now, like Reasoning, Running a command, Making changes or Waiting on you, with a small mark for each and how long it’s been. When nothing has come from an agent for two minutes, the line says so.
- Chats read as one text while an agent works. Commands no longer add rows between its paragraphs or push them around: the line at the end counts the steps, and you can open the count to see every step in order, including the ones that failed on the way. If a turn ends on a step that failed, that step stays in the chat. Older conversations look the same.
- Bots have larger, more colourful faces. Their last reply appears under their name unless they’re offline or need your attention.

- When a computer joins, the others send it their usage history in about a tenth of the data. A long history used to take megabytes a minute for hours.
- Following a chat on another computer uses a small fraction of the data it did: only what’s new is sent, not the last 100 messages again after each step.
- Agents get background command results while they work. When an agent is idle, commands that finish together share one wake-up and leave your message queue clear.
- Bots and sessions can start a review or send follow-up instructions when one of their sessions finishes or asks a question.
- When a computer restarts, conversations and bot chats keep the model name and effort while Kuvo checks which models are available again.
- Kuvo clears a stray test bot and lets you choose a real bot with the same name in the Vault.

- While Kuvo summarizes a conversation, the message appears only once, beside the spinner.
- Settings shows the last copy of a sleeping sandbox’s settings. Changing a setting or opening a tab for the first time wakes the sandbox. If it can’t wake, you can retry without retyping your change.
- **Group Chats** bring bots and sessions on different computers into one conversation. Pick a leader and send your question, or let a bot start the chat. You can join in, ask a member directly, stop the discussion or ask for an update while a check runs. The leader leaves a written result in the chat and links to it from its own conversation.

- The payment confirmation page now shows the Kuvo logo after you pay for a sandbox.
- Bots keep working while you answer a Vault request. Kuvo shows a matching saved item first. You can search for another, add a new one or fold the request above your message.
- Reopened conversations show when you’re reading a saved copy. New messages from another computer appear even if older history fails to load, and you can retry a failed refresh.
- Plans shows what you’re buying while you pay in your browser, then shows a checkmark when payment is confirmed.

- In the Vault, **Who Can Use It** lists the bots, groups and projects with access. Search for a bot to add it, choose when it asks you, or pause access without losing your choices.
- New computers and sandboxes can now use and save model defaults in Settings › Agents without connecting to a Mac.
- Bots now show when their sandbox is asleep or waking up.
- Library items from another computer now appear even if it was still starting when Kuvo first asked for them. Kuvo skips sending a second copy when nothing changed.
- Computers use less data when they reconnect. They check their saved copies and catch up on changes to shared settings, archived sessions, notifications and the Library.

- Bot faces move more smoothly, keep their eyes inside the outline and show when they’re thinking, waiting for you, blocked or done.
- Older Work Queue items now reach the main computer even when you add an item there at the same time.

- You can add a computer you previously removed using the code in Settings › Add a Computer. Its conversations, projects and files stay on it.

- Welcome lists your accounts in one place. Choose **Sign in** and Kuvo installs what it needs. You can **Skip for now** even while it’s installing or waiting for sign-in.

- Linking several Work Queue items at once leaves less time waiting for other edits. If a link is invalid, Kuvo leaves the whole set of links unchanged.
- Join your setup from Welcome or Settings › Add a Computer on Mac, Windows or Linux. Enter the 12-symbol code, compare the numbers and approve on the computer that made it. Servers use the same code and approval in the terminal.

- Computers running the latest Kuvo use less relay traffic while idle, even with shared notices and a large Work Queue.
- Macs on 0.7 or 0.8.0-beta.1 with beta updates turned on can find the latest 0.8.0 beta.
- On Mac, the permission guide now shows how to add Kuvo Helper with + if dragging it into System Settings doesn’t work.
- Kuvo opens Chief after setup without asking you to choose a project or folder.
- On Windows, the model picker lists models in Chief, projects and chats after the first message.
- Chief and new sessions prefer a signed-in coding agent when you haven’t chosen a default model.
- Accounts can check older OpenCode sign-ins on Windows. A failed check of an external connection no longer says the sign-in ended.
- On Windows, Welcome and Accounts use Windows installers for coding agents and show how to install them in PowerShell if needed.
- After an update, your bots stay in Bots without also appearing in Chats. Conversations brought over from the earlier Mac app open faster.

- Idle computers use less relay traffic when both run the latest Kuvo.

- In narrow conversations, the usage limit reset time moves below the account so both stay clear of the arrow.

- In Bot Settings, collapsed memory files show “Draft” beside the name when they have unsaved edits.
- Find text throughout a conversation with ⌘F or Ctrl+F. Enter goes to the next match and Shift+Enter goes back. Select text to copy it as Markdown, including links, lists and code blocks. Shift+Arrow extends a selection, and you can select error messages too.
- Watching a browser on another computer uses less bandwidth when the picture stays the same.
- Unlinking the last session working on a Work Queue item restores its earlier status if Kuvo moved it to In progress. Open questions and statuses you chose by hand still take precedence.
- When OpenCode Go reaches its weekly usage limit, Kuvo holds the turn, including a wake-up. It continues when the limit resets or you switch models.

- A background subagent can still ask for permission to use Kuvo tools after its parent finishes a turn.

- Claude Code can keep working through a second connection drop while Kuvo checks which permissions still need an answer.

- A subagent can resume after a gap in its output even when another process is writing to its conversation.

- After an update, Claude Code can still follow up on a background task that started before it appeared in the list of running tasks.

- If part of a command needs higher permissions, Kuvo still stops the processes it can and reports any it couldn’t stop.
- Kuvo checks that a stuck command still owns the same processes before stopping it. Long tool calls stay visible to the stall check even if it missed an update.
- On Windows, stopping a command with many child processes takes less time.
- Vault requests are ready to answer as soon as the conversation shows that it’s waiting.
- Vault hides values in requests even when the spacing changes to nonbreaking spaces or other Unicode whitespace.

- Updates no longer list a sandbox on standby as unreachable.

- Sandboxes stay awake during project transfers and for wake-ups due in the next two minutes.

- Account uses the same sandbox names as Computers. Sandbox exports can follow redirects within the same storage service.

- Starting a session on a connected sandbox waits while the sandbox comes out of standby. A retry starts the session only once.

- Granted sandboxes start getting ready right away. A request over the remaining grant limit can no longer open a paid checkout. Once a cancelled sandbox is deleted, its place on the grant is available again.

- Sandboxes can take work again when their clock is out of sync or the provider refuses standby.
- Kuvo remembers delivered notices when two messages include the same notice and one is edited or removed.

- Kuvo remembers stopped work and pending notices even if you disconnect while it saves them.
- After a restart, updated computers check whether usage history has changed before sending it again.

- When the main computer changes, Kuvo skips duplicate Work Queue downloads and keeps the copies it received if it needs to retry saving them.

- A side chat stays in its original tab if you switch conversations while it starts.
- If Kuvo can’t read a bot while another computer is trying to delete it, its wake-ups and watches wait. Other bots keep running.
- Vault closes a visible integration token when a refresh finds that the token was replaced, even if it’s still saved under the same name.

- Changing an integration’s link clears its key and headers. Closing the form or leaving Marketplace discards the draft and any late reply.

- On Windows, background commands and commands using Vault values no longer inherit Kuvo’s internal variables under different capitalization.

- If a skill changes on another computer, you can review your draft and save again on older versions of Kuvo. Settings fields that become locked while you edit now stay locked after a refresh.

- Computers can follow a change of main computer and keep shared settings added by a newer version of Kuvo.
- Shared .env files now refresh with your project. Clean projects still clone and update from their Git remote, with only the shared files sent from your other computer. Kuvo keeps local edits and tells you when it skips an update. Only the computer the project comes from offers to share those files.

- If Git can’t write the project folder on this computer, Kuvo reports the folder problem instead of asking for a key.

- Cleaning up a large project copy no longer makes other requests wait.

- Trying a project copy again waits for the stopped copy to finish unpacking.

- Stopping a project copy now sticks even if a progress update arrives at the same time.
- Interrupted browser downloads can resume after a restart. Kuvo moves the finished file into Downloads even if it missed the start.

- Saving a bot memory file preserves its UTF-8 byte-order mark, even when you replace the whole text.

- Unsaved edits to each bot memory file come back after a restart. If the file changed in the meantime, saving still checks the version you started from.

- After a restart, Kuvo keeps bot profile edits that are waiting for another computer. Pressing Return or Escape keeps the waiting text until the computer answers.
- A computer that rejoins your setup can share its Library again after its saved copy was removed.

- Older computers get updated usage price estimates when the computer sharing them restarts.

- If a saved Work Queue file becomes unreadable, Kuvo keeps it intact and reports the problem before accepting more edits.

- Work Queue edits made in quick succession keep changes from another writer, even when the computer gives both saves the same timestamp.

- When another computer takes over the Work Queue, it checks for newer edits even if the saved copies report the same number of changes.
- When a subagent’s saved parent is missing, Kuvo can still wake the session running it so it can stop a quiet command. If the parent is gone, Kuvo checks for the bot the session reports to.

- Leaving the Work Queue saves the field you were editing. Clearing a description also survives a restart.

- Quick changes to a Work Queue item’s properties and text save in turn. You can still change its priority or status if an agent edits it while you type. Reopening a description after attaching a file uses the saved text.

- Work Queue descriptions keep their attached files when you restart Kuvo and wait for pictures you’re pasting before saving.
- Computers running older versions of Kuvo can see their integration sign-ins when another computer adds a larger skill.

- You can add a Vault item just after linking a computer. Kuvo finishes bringing over older items before saving, so you won’t be asked to retry an item that was already saved.
- If an update interrupts a turn, waiting messages keep the order you chose.

- When you hold a queue, waiting messages stay put as the current turn ends. A saved draft you choose to send next goes first.

- Kuvo checks for the next update as soon as 0.8.0 finishes moving your files.

- If you reinstall Kuvo after keeping data from an older version, Kuvo still checks whether you need 0.8.0 first. On Windows it links to the installer. On Linux it opens the release page with the install command.
- The browser checks local files before a new tab opens them, including popups from another local page.

- Browser history keeps the first page’s title when it sends you straight to another site.

- Forms that open a new browser tab now show the result there without submitting again when the browser restarts.

- A sandbox that misses its registration deadline gets a fresh start. A single provider sign-in failure no longer cancels the order, and separate provider problems each reach the owner.

- Resubscribe no longer gives you a blank computer if payment arrives after your data is gone. Kuvo cancels a renewed plan that no longer covers any computers and alerts the owner to review the charge.

- Kuvo checks payments received during a sales pause when rentals reopen. Requesting an app sign-in code no longer invalidates the owner panel’s code.

- If a sandbox can’t be made, Kuvo waits for cancellation to be confirmed and refunds payments that were still pending when the plan ended.
- Settings keeps the last known data read-only while it reconnects to another computer.
- Messages waiting for a computer to wake stay queued if the relay temporarily can’t check which computers are linked.

- Long sandbox exports keep going when download links expire, as long as the files still match.
- Messages waiting for a project still go through if the agent takes more than ten minutes to reconnect. Refreshing a copy keeps its local `.env` files.
- A session you start in a worktree on another computer waits for its own checkout. If the project is still unavailable, you can try again without risking edits in the project folder.
- Stopping a project update lets Git finish writing before sessions resume. Projects with the same name from different computers get separate folders.
- On Mac, only the first notification waits for you to choose Allow, however long you take. Other banners no longer arrive in a burst afterward.

- Kuvo reclaims disk space from interrupted skill transfers when it next starts with complete installation lists.
- Skill import lists linked instructions and unreadable folders, refuses copies through replaced folders and keeps names deleted on another computer reserved.
- If the main computer goes offline during a skill update, another computer waits up to two minutes for the latest skills before taking over with the copy it has. Sending a skill again can replace missing files on the main computer.
- The owner can see whether paid rentals are on during a failure pause and turn them off without ending the pause.
- Opening the model picker now checks Claude Code for your account’s models before your first message. It shows versions and includes Fable when your account offers it.
- Answered questions appear once in a session, with the answer and who gave it. Older questions show “Answered” when Kuvo can’t verify the details.

- Sessions can open screenshots and other files attached to Work Queue items, even when another computer keeps the queue.
- When your main computer is away, changes from any session to a new Work Queue item now follow it in order. If the item can’t be added, Kuvo tells you which changes it couldn’t save.

- When a session asks its bot a question, neither shows “Waiting on you” or counts toward Needs you. You can still answer in the session.
- Rented sandboxes can go on standby after an idle hour while you follow the Work Queue and other lists.

- When paid rentals are off, Plans still shows the sizes you can rent with a grant and offers to notify you about the others. Computers you already rent keep working.
- Send Feedback in Help now opens a private form and keeps your draft until you send it. Report an Issue on GitHub opens a public issue separately.
- Sessions a bot or another session starts stay quiet, even after you open them: no unread dot and no notification. They get your attention only when they need your answer, or when they reply to a message you wrote in them.
- On Windows and Linux, open the menu above the sidebar with Alt or F10. It leaves the conversation visible and includes Settings, Check for Updates, Help and Quit. Linux window buttons follow your desktop’s layout.
- On Windows and Linux, open a waiting session from Kuvo’s tray icon even with the window closed. Settings › General shows or hides the icon on this computer, including in the Mac menu bar.

- Each computer’s Overview in Settings groups permission warnings together and puts Kuvo’s update status above Details. Sandbox billing notices now sit with the plan.
- New sandboxes install coding agents for the sandbox user and get a compatible OpenCode automatically. If an update fails, Accounts explains what happened and what to do next. If Codex declines browser sign-in on a sandbox, Kuvo asks it for a device code.

- The Browser pane keeps its size and zoom while a bot works on the page. If you resize the pane during a step, the page adjusts as soon as that step ends. Narrow panes also show sharper pictures from another computer.
- Add a Computer now shows a short code you can type on the new computer. Check its name, system, address and matching number before you approve. Scripts can still use the long code.

- Resending a failed message now closes the editor and leaves one copy in the conversation. After a limit, Kuvo names the model that continued. If OpenCode needs an update, the conversation links to Accounts on the computer that ran it.
- On new rented sandboxes, agents can run Docker and Compose and install Ubuntu build packages with `kuvo-install`.

- Click the + at the end of the browser’s tab previews to open a blank tab and start typing an address or search.
- On Windows, bots can use SSH keys from your vault for SSH and Git. Kuvo checks each bot’s permissions and keeps the private key in the vault.
- Questions appear above the message box as soon as a bot or session asks them. It can keep working without showing a failed tool or “Waiting for you”. Fold the card into a pill and reopen it with your answers in place. Number keys stay visible as you pick.
- Popovers and hover cards now line up their headings and rows with the same spacing as menus. The cloud card in the sidebar has less empty space on the left.

- The card on a session in the sidebar keeps its labels close to their values, and a long branch name is cut with an ellipsis inside the card instead of running past its edge.
- Rented sandboxes now check for updates when they wake and switch versions between turns. They stay asleep until you need them.
- Import skills of up to 20 MiB and 2,000 files from your coding agents. Once your computers update, they send only changed skill files to each other.
- A computer that was asleep when you renamed a skill no longer brings back the old name after the main computer changes.
- Large Work Queues respond faster to edits. Connecting another computer no longer makes your existing computers send each other their Insights history again. Unchanged archives use less data.

- A Mac's Details in Settings now name the Kuvo it runs, instead of an old version from before the app updated (beta.12 on beta.67).
- When you sign in again or change your Codex plan, Kuvo refreshes your plan, limits and available models automatically.
- A bot's page no longer says “Couldn’t check the whole Work Queue.” when every computer answered: a computer on this version keeps its items on the main computer, so it isn't waited for. A section that couldn't be read shows Try Again instead of a grey line; one that's missing another computer's part shows what came, with its count, and names who didn't answer (“Windows PC didn’t answer.”).
- On Plans, the buttons line up across sizes and stay level when you switch between Monthly and Yearly. The plans, buttons, specifications and work licence stay in place when sales pause or a size sells out. The work licence row says "Not on sale right now" when it can't be bought.
- The card the rail's cloud button opens ("Computers from Kuvo"), and the card shown on hovering a Work Queue item, now stay open as the pointer moves onto them, so See Plans, your computers and what else is on them can be clicked.
- Settings no longer says a sandbox is behind when it already runs the current release. The update menu also flags a different build of the same version.
- Instructions, Work Queue descriptions and comments, new bot jobs and pull request descriptions now highlight Markdown as you type. Choose Preview to see how it reads, then Write to keep editing.

- Edit a bot’s Job and each Memory file right in their tabs, even on another computer. “Takes work from” appears only in Work. Multi-line fields scroll to their edge before the page moves.
- On a bot's page, Add Bot… lists each bot with its face, and no longer adds a cut-off “computer · job” line: a computer name shows after the name only when two bots in the list share it.
- Try Again now appears beside errors in Accounts and other settings, Marketplace, group chats, the Work Queue and the Move menu. A bot’s page also fills in missing sections when a computer reconnects. If Mark Everything as Read fails on some computers, Try Again asks just those computers.
- Everything that folds open now has its chevron at its end (⌄, then ⌃ once open), its title flush left: the Vault's integration tokens, the computer page's Details, Breakdown, Advanced, Other ways to sign in, the import and export sheets, bots already in Kuvo, and the pill that folded questions become.
- A sandbox that can't be made no longer says “Getting ready…” forever: its page and its row say it couldn’t be made and that Kuvo has been told. One that's getting ready for longer than setup ever takes says it's taking longer than expected.
- A paid sandbox that can't be made is refunded by itself: its plan ends at once, and once the payment is back, its page and its row say so.
- Sandboxes stop selling when paid ones can't be made for two different people within a day, until Kuvo's admin has found out why; sandboxes already sold keep running.
- A bot can't be deleted while it's moving to another computer: Delete says “This bot is moving to <computer>. You can delete it once the move finishes.”, on every computer. A delete you made on another computer before the move started waits for the move to end, and is done on the computer that has the bot then.
- A computer's Work Queue that's still starting no longer asks you to try again: the app retries by itself.
- An answer to a Codex subagent's question that Codex was slow to take, or that was being sent as Kuvo stopped, is no longer lost or sent twice: answering again first checks whether the subagent already has it. If it does, the conversation shows the answer it got, and a different one isn't sent. If that can't be told yet, Kuvo says so: the same answer can be sent again at once, and a different one after a couple of minutes.
- An OpenCode turn that's running while Kuvo updates now carries on after the update even when Kuvo is slow to hand it over. If it can't be carried over, it shows as stopped and OpenCode stops it too, instead of running on where you can't see it. A turn running when Kuvo is turned off shows as stopped when Kuvo starts again, instead of working forever.
- A session keeps going, and keeps everything its agent wrote, when its conversation can't be saved for a few seconds because something else is using it, instead of ending with "database is locked". Stop still ends it at once.
- A Claude Code turn now goes on when only Kuvo's connection to it drops for a moment, instead of ending as "connection lost": what Claude Code asked meanwhile is shown once, and a message Kuvo can't tell arrived is never sent twice (that turn still ends as before).
- When a background command ends and its conversation can't be woken right then (it's moving, or its sandbox is paused), Kuvo tries again over the next few minutes instead of waiting for its next start; records of commands it was told about over a week ago go with their output.
- A project copied to another computer keeps an edit a session makes there while a refresh's new commits are still arriving, instead of the refresh writing over it. Bringing changes back works where the project already has a branch named from-<computer>, and a copy's package (with any .env files) is removed from disk a day later even if no other copy is made.
- Deleting a conversation in Storage finishes once it has begun, even if the app disconnects partway, instead of leaving the conversation closed until Kuvo restarts.
- Every limit on a usage card is drawn the same way, a month's as a 5-hour's or a week's: its name on one line, when it resets as a short time ("1h 22m", "15d 5h") and how much is used, over a full-width bar. The card's top always says when it was updated; a limit with an old reading says how old on its own line, and one read too long ago to show says it started over, instead of "1 of 2 limits current" at the top and a stray "Current" label. Starting to drag a pause slider on a card shown by hovering pins the card, so it no longer closes under you; clicking a usage circle whose card is pinned unpins and closes it.
- The usage card for an agent with one account is simpler: no line to pick the account, and no "agent · plan · account" title at its top (hover the agent's mark to see it).
- After paying for a sandbox, the browser tab shows "Payment received." and says the sandbox is getting ready in Kuvo, instead of a missing page.
- A sandbox's exported data comes as its archives and a README that names no hosting service, each file checked as it downloads; any file that can't be checked fails the whole export instead of leaving a partial one.
- Resubscribe on the banner over a conversation with an ended sandbox now brings back that sandbox, as its page's Resubscribe does, instead of only opening Plans.
- A bot's request for a Vault item no longer shows a value it may use that it wrote with other spacing (a tab or line break in place of a space), once the request is on one line in its card, the bell or a notification.
- A work licence paid from a checkout you opened before buying a sandbox that includes one now stops renewing too, instead of charging you for both.
- Adding an integration with an API key copied as “Bearer …” now works when you also give its header name.
- Kuvo notices a session whose command has printed nothing for ten minutes while using almost no CPU (half an hour where its agent shows a command's output only at the end), or whose agent has produced nothing with no command running, and wakes whoever oversees it once with the command, output and CPU. A quiet command's row says how long it has been quiet; an agent producing nothing is marked stuck. The new `stop_command` tool stops only that command so the session can carry on, and refuses where the command's processes can't be told apart from another session's. A command that keeps printing or using CPU is never flagged however long it runs, a working subagent or long thinking isn't taken for silence, and time the computer slept doesn't count.
- In Settings › a computer › Accounts, each signed-in account row leads with a person or key glyph, shows the email or account name, and puts a known plan or “API key” in a quiet chip; an unknown plan shows nothing instead of “Plan not checked”.
- A sandbox on standby now wakes when you pick it in Runs on, bring its changes to this computer, or copy a project's .env files to it, instead of saying it isn't answering.
- Sandboxes: renting one on a grant goes straight to Computers with nothing to pay (no checkout page), Plans lets you take only as many as the grant allows, and sizes that aren't on sale yet say so rather than "Sold out". A granted sandbox can be cancelled from its page, Resubscribe shows on one that can come back even while sales are paused, and an erased sandbox leaves your computers at once.
- A sandbox now goes to sleep after its idle hour (Kuvo's own background jobs no longer keep it awake), and one woken from sleep starts working the first time instead of restarting once.
- Every computer on a version before 0.8.0 updates to 0.8.0 first, then to newer releases; a computer that can't take a newer release yet says it updates to 0.8.0 first.
- A Mac with an earlier Kuvo Code that opens a newer Kuvo downloaded by hand now gets a Download Kuvo 0.8.0 button, instead of a Try Again that was only refused again; 0.8.0 moves your sessions, then updates to the newest.
- Every computer on a version before 0.8.0 updates to 0.8.0 first, then to newer releases; a computer that can't take a newer release yet says it updates to 0.8.0 first. Once 0.8.0 is confirmed, it looks for the newer release at once, and a Linux machine still on 0.7.2 or 0.8.0-beta.1 gets 0.8.0 from its Mac even after that Mac has moved past it.
- Saving an edit to a waiting message that's still being handed to the agent says to try again after 20 seconds, instead of waiting until the agent answers; the message stays as it was.
- Browser downloads arrive in a folder of Kuvo's own and move to Downloads once complete, so a large or slow download is kept and named, and one that finished just as Kuvo quit is kept at the next start.
- A bot edit waiting for its computer keeps its words through a restart and a later refusal, and Escape in that field goes back to the waiting words without sending anything.
- Unarchive in Archived Sessions works from any of your computers, also when a message is waiting in the conversation.
- A Work Queue item's title and description keep what you wrote for that item alone: leaving its page saves them, New Item and items opened from it have their own, a save answered after you've moved on says what happened on its own item, and words not saved yet are still there after Kuvo restarts.
- A session's sidebar hover card shows a tinted state tile, its title, and a panel of rows for its folder, branch, changes, pull request, model and when it was updated.
- When you share anonymous usage, Kuvo now also sends why an update failed, which area the app opened to, where a freeze happened, what Kuvo was doing when it crashed and how long it had run, why a computer's link dropped, and whether macOS let a notification show; each is a fixed word or a number, listed in docs/telemetry.md. With sharing off, Kuvo keeps nothing for it on disk and runs no timer for it, and a computer that starts while your other computers have sharing off sends nothing it kept from before.
- A setup you already had gets Chief once when its computers update, ready past getting started: it comes once every computer has updated, lives on your main computer (one without the app too), and never comes back after you delete it, also once another computer becomes the main.
- Import lists skills it can’t bring in with the reason, instead of leaving them out.
- When copying one skill fails during Import, the skills after it are listed as not tried.
- Skills from a GitHub link and Kuvo's list are checked once a day for newer versions, and Marketplace shows Update on the skill's row with the changed files and SKILL.md's diff before you install it.
- When the daily skill check finds new updates, Kuvo's notifications show one notice naming the skills, and clicking it opens Marketplace › Skills; the same versions aren't told again.
- Routine wake-ups on every coding agent, not only Claude Code and Codex, are first checked by that agent's cheapest model, so a bot wakes in full only when the news really needs it.
- The Library's list, the Work Queue's rows and lanes, and the Files tree now share the other lists' row spacing, hairlines, hover and focus ring.
- Marketplace's check with the main computer no longer keeps a processor busy on a computer sharing a setup.
- A linked Work Queue item that a turn put in progress returns to Needs you while the conversation has an open question, even if the agent finished its turn before you answered.
- If an integration's key is saved but turning it on for this computer fails, the key field clears and the failure is shown beside the added integration.
- When a question card can't be saved, the agent is told and its turn continues instead of hanging.
- A project placement that failed or was stopped no longer keeps messages sent to its session waiting.
- A project put on this computer from another is made beside its folder and moved in only while the folder is still empty, so a failed or stopped try never removes files written there; stopping an update that is already writing the project lets it finish first, and Try Again then runs once after it.
- A Work Queue change that waited for the main but can never be sent is refused once with its recovery copy and a notice.
- A refused Work Queue change's notice says where its original text is kept on this computer.
- A new setup opens on Chief, your main bot: its greeting comes first, with a getting-started checklist under it that ticks itself as you go and shows a step under way while it happens. Each step is one click away, × puts the list away for good, and it softens to "Ready to go" once you can work. Before any coding agent is signed in, Chief offers sign-in buttons where the message box goes, then a few starters. Chief is pinned first in Bots as Main, ⇧⌘C opens it from anywhere, and a Chief made on a new computer is given the computer's usual model the first time it works.
- When a lead denies a session's permission request with a reason, the agent hears the reason as the denial's message.
- Adding an integration that uses an API key from the Vault shows its computers' connection states without browser sign-in wording, and a computer still receiving the integration or key turns connected on its own.
- The work watcher keeps its state files on a background lane, so waiting on their lock or rewriting them no longer pauses replies and wake-ups.
- Long-running coding-agent conversations forget old tool commands and tasks instead of holding them for the whole thread.
- Answered questions and permission requests leave the notice history as soon as they're settled, so old requests stop piling up.
- Checking whether a grouped routine message was already delivered no longer reads every saved message in a long conversation, so messages and wake-ups reach busy bots faster.
- Adding a link that takes an API key shows four simple fields with no header settings; Kuvo tries the usual headers itself and asks for a header name only if both are refused.
- When switching to a new release fails, Kuvo says what went wrong instead of stopping silently.
- A message you steer into a working conversation isn't taken for delivered while its agent is still being asked, so a restart sends it instead of losing it.
- Antigravity shows each model's real context window before the first message, a summary Kuvo starts at the limit is automatic, and usage from a steered prompt still counts after a handover.
- When a coding agent's turn ends before it reads a message you steered into it, the next message hands it those words under a heading about its own conversation, not as another agent's.
- A long message sent to another computer that has to be cut short after a move or rollback tells the sending agent it went only in part; its reader sees where it was cut and can ask for the rest.
- An older setup moves a saved old relay address to link.kuvo.run when its box starts; a relay you chose stays as it is.
- On a bot's page, a busy or slow computer keeps the page normal, while a computer that's offline shows its last page read-only with one quiet line saying when it went offline and that changes wait.
- A bot's page shows its memory and who it takes work from (with Add Bot…) for bots on this computer and on another one, including bots with wake-ups or recent activity.
- A message you send to a Cursor or Grok bot mid-turn reaches it at its next step, and an Antigravity bot hears one while it waits on a command or subagent, instead of waiting for the turn to end.
- Claude Code plan usage is read when a window has no percentage yet, instead of showing “Plan not checked”.
- Any conversation's agent can run a long build, test or command in the background with the new `run_in_background` tool: it shows in Activity and can be stopped there, and wakes the conversation once with its exit status, last output and log path when it ends (or says it was interrupted by a restart); a stopped conversation gets no wake.
- An OpenCode conversation that ends its turn while a command it started keeps running is woken once with the command's exit status and last output when it ends; a conversation you stopped stays stopped.
- Editing a queued message holds it on a short lease while the editor is open, so it isn't sent unedited when the turn ends; Save sends your change in its place, Esc puts the original back in the queue, and quitting, crashing or losing the connection lets the original go on too.
- A usage ring keeps showing a current limit's share when another window has started over, and long limit names such as Fable · Weekly are no longer cut to initials.
- The side panel's tab bar has one + tab at the end of its tabs that opens a new browser tab (the New tab page with its search and address field).
- Add a Computer's card for a computer from Kuvo sits on a lighter raised surface without a blue outline, beside the plain card for your own computer.
- Settings › Kuvo Account's See Plans buttons look like the in-app pages they open, without an external-link arrow, and Plans keeps each size's price, button and hardware level across the columns even when a description wraps.
- The cloud button beside Help in the rail still offers Plans while sales are paused, so you can join a size's waitlist.
- The @ list in a conversation includes bots from all your computers, naming the computer a bot lives on.
- Claude Code and Grok subagents run in the background by default, so a bot keeps taking steps and your messages while they work.
- Add a Computer also adds a server with a setup code: it shows the one-line install command to run on the server and the code, how long the code lasts, and says when the server joins.
- Settings › Agents calls it Default model; its picker lists every agent’s models with their icons and accounts, and new sessions start on the model you chose.
- Local `.html` and `.htm` files opened from a conversation show as a page in the side panel's Browser tab, in a separate browser session without your sign-ins, not as source text.

- On a bot's page, change its avatar from the header; Name, Description and Job sit together in one card in Settings, and the extra model picker and Edit Profile button are gone.
- Marketplace › Skills can import skills from the Claude Code, Codex, Cursor, Grok, Antigravity and OpenCode folders on this computer, with a choice to keep both or skip when a name is already taken.

- You can now pin, rename, archive or delete chats on your other computers from the sidebar, using the same menus and shortcuts.

- OpenCode shows provider logos in Settings and in the Add Provider picker, and the model picker shows every provider's logo.
- Mac updates are smaller and need less disk space.
- Agents keep working after asking a question. You can keep typing, expand a stack of questions above the message field, and answer or dismiss each one when you’re ready.

- You can allow or decline OpenCode’s web search request and choose a search provider in the conversation.

- The green check in the title bar disappears ten minutes after your computers finish updating.

- Sandbox sizes are now Small, Medium and Large. Plans shows the price per sandbox and the total when you add several. Prices and hardware are unchanged.

- Small now includes the work licence, just like Medium and Large. When a sandbox covers your next work licence renewal, the separate licence stops renewing and stays valid through the period you paid for. You can turn renewal back on in the billing portal.

- Plans puts sandbox sizes side by side so you can compare prices and hardware. Each size shows the monthly or yearly total beside the quantity, above its buy button.
- Click a usage circle to keep its card open. Drag the mark on either bar to pause that account at a usage limit, or drag to the end to turn pausing off.
- A usage circle shows the same card on hover as on click, all usage numbers are percent used, and resting on a pause slider explains it.
- Drag the mark on the Activity context bar to choose when a conversation is summarized. Activity groups subagents in one row and clears the red failure count when you open the session.

- Plan limits show actual usage and reset times. Kuvo no longer predicts when a plan will run out or sends notices based on those predictions.

- Plans shows the monthly or yearly total beside the number of sandboxes you choose, above the buy button.

- The rail puts your most-used agents first, based on the last 14 days across your computers. The usage circles stay in place while you point at the rail.
- Kuvo uses less CPU and forces fewer writes to disk while coding agents stream replies.

- A new session set to run on another of your computers can start in a project from the one you're on: it's put there as the session starts, and your first message waits until it's ready.
- A session that runs on another of your computers shows its progress while its project is put there. It asks before copying .env files, offers a fix when something is in the way, and can bring that computer's changes back to the one you're on, on a new branch.
- Dividers in popovers, cards and menus now line up with the text.
- When the main computer catches up, Work Queue notes and items appear once, and a retried change leaves newer edits in place.

- Codex plan limits stay current after Codex goes idle. Merged Cursor plans no longer show old limits for Cursor Models or Other Models.
- The model picker keeps new and renamed OpenCode models up to date, even after OpenCode stops.

- Vault hides suggested names and sites that contain a saved value the requesting agent can use in a command.

- When saved items change on an open Vault request, number keys pause briefly so a key meant for one item can’t give another.

- You can save a new API key, sign-in, SSH key, text file or note right on a Vault request, even when you already have one. You can also pick a saved item or decline.
- Session lists catch up after a failed transfer or a restart that reuses an earlier timestamp.

- Kuvo uses less bandwidth when computers reconnect or sit idle.

- When a computer reconnects, its Work Queue checks for missed changes right away, including labels removed while it was offline.
- Kuvo emails now use a card that adapts to dark mode, with larger sign-in codes that are easy to copy.
- Kuvo uses less bandwidth while another computer is asleep or offline.
- A Mac’s Overview now shows which permissions Kuvo Helper needs and opens the right pane in System Settings.
- Sessions and side chats now take their title from the first words you send when the coding agent doesn’t provide one.
- Add Integration can save an API key in the Vault or use one already saved for the same host. Bots can use the integration without seeing the key.

- A session can start in a project on another of your computers: the project is copied or cloned there, the first message waits until it's ready, and what was done there can be brought back onto a new branch.
- Claude errors now show when a token has expired while keeping the token hidden.

- Settings stops showing a usage reset countdown when it reaches zero.

- Vault now explains when an item changed while you were editing it and only says a save failed after you press Save.
- Cursor finishes your current turn before switching to SDK 1.6.0 for your next message.

- Antigravity keeps files you add or edit in a skill folder when Kuvo updates or removes the skill.
- A Work Queue edit that was waiting during an update now leaves a newer queue format untouched.
- When you remove a computer-only skill, Kuvo names the computer and leaves skills with the same name on other computers alone.
- The Work Queue keeps No Label and its open count when you remove the last label.

- Type @ to mention a bot or session. The list shows each bot’s avatar and leaves out files. & is plain text in new messages.
- Wake-up times, canceled wake-up summaries and Work Queue numbers stay on conversation steps when an agent rewords the reply.
- Restoring a skill keeps private files on their original computer and returns nested skills to their original folder. Other computers’ edits stay in Recently Deleted, and a delayed delete can’t remove the restored skill again.
- When you share anonymous usage, Kuvo measures how long the window and Sessions list take to appear at startup.

- Agents get a short preview of long tool answers and can read the full result from a temporary file on the same computer.

- Attachments scroll sideways in one row above your message. When they don’t all fit, the count sits beside the row so every remove button stays within reach.
- Antigravity keeps showing your plan while its usage reading is current, even after the agent stops.
- Small browser downloads keep their file names and appear in Storage even when Chrome reserves a temporary name first.
- Archived Sessions lets you delete or unarchive a session you archived by hand after a turn.
- When your main computer is away, Kuvo tells you immediately if you try to rename, unlink or add a computer. It also tells you when to try again.
- Accounts numbers unnamed accounts before sign-in and shows which account you’re removing.
- Bots hear when a session pauses at a usage limit and get its report once it resumes and finishes.
- You can save a Vault item only on this computer while another computer is waiting for an update. Kuvo names the computer when shared changes have to wait.

- You can fill out an integration’s form or open its sign-in link right in the conversation. Kuvo masks passwords as you type and leaves those answers out of saved replies and backups.
- Open a bot’s page to see its work, job, memory and settings, and choose which other bots can give it work.
- If a bot’s computer goes offline while you edit, Kuvo warns you and keeps your draft in Settings, even after you restart the app.
- Group tasks wait for you to start them if Kuvo can’t confirm that every bot takes work from the lead.
- A bot can use the personal page you show beside its conversation. Other bots’ task tabs stay private.
- Clicks and typing go only to the page you’re viewing, even when someone else is viewing a different tab.
- Restarting the browser skips form results, including those opened in new tabs.
- After upgrading, personal tabs saved by older versions reopen blank because those versions could save form results as ordinary addresses.
- Each computer has one Browser tab. Preview, pin and rearrange pages there. Popups open as tabs, and Kuvo remembers your tabs and selection after a restart.
- Browser tabs follow title changes after loading. When a popup closes, Kuvo returns to the page that opened it.
- The Browser now streams changes from Chrome at your display’s resolution on the same computer.
- Storage shows the size of deleted browser downloads. You can undo cleanup for 7 days.
- Full Access uses a key icon. The lightning bolt still means Fast.
- Browser sign-in requests now appear in the conversation that asked, including when it runs on another computer.
- When a bot can’t start because its account is signed out, the conversation names the computer and explains how to get going again. The sender also hears why the bot couldn’t start.
- Accounts groups sign-ins under each coding agent, with one version and Update button per agent. OpenCode providers appear together. Stalled downloads retry once, and Details shows what went wrong.

- Projects lists your worktrees while Git checks them. Storage checks which ones are safe to remove without waiting for folder sizes.
- Each conversation remembers whether its side panel is open, how wide it is and which tab you last used, even after you restart Kuvo. New conversations start with the panel closed.
- When the computer signed in to your Kuvo Account is off, you can sign in again on the computer you’re using to manage plans and your work licence.
- Pick an account in Usage to see its limits below the list. You can pin accounts for every provider. OpenCode Go keys with matching usage share one row across computers. Different Console workspaces stay separate.

- Set Pause At on a bot or session’s Activity card from any computer. Customize lets you show or hide it independently of Context.
- Deleted bots stay off your computers’ Bots lists and stop running wake-ups and watches even if Kuvo restarts before moving their folders to the trash.

- Agents can tell when a message reached a busy agent or is still waiting, and how long its turn or current command has run.
- If a background task starts a follow-up turn that gets interrupted, queued messages go through automatically unless you pressed Stop.
- When a paragraph or bullet in chat mentions three or more Work Queue items, each shows just its status and number. Hover to see the title or click to open the item.

- Fixed a race that could leave Kuvo unable to return to the previous version when an update failed to start.
- A rented sandbox that's still your main computer when its data window ends is kept up to 7 more days, and you get one mail asking you to open Kuvo on your Mac so it can take over.
- If you open Marketplace or another page while a computer is restarting, Kuvo now tells you when to try again instead of leaving the page waiting indefinitely.
- A new usage reading from a turn stays current if the next account check fails.
- Files attached to waiting messages and pending drafts survive cleanup even after you edit them out of the original conversation.
- Branching a conversation and editing the original during startup keeps the new branch’s attachments intact.
- A computer with many conversations answers sooner after a restart or update: files left by deleted conversations are cleared after it starts answering, not before.
- Agents get the Work Queue in shorter pages and can open any item for details.

- Each computer can update as soon as the release is ready, without waiting 15 minutes after publication.
- A session started on a sleeping sandbox, or a chat or bot moved there, wakes it and goes once it's ready, instead of failing as away or waiting a minute to try again. A message to a conversation started on a computer that had just woken is no longer refused as if its model were gone.
- A new sandbox comes with Python, CMake, Clang, ripgrep, SQLite, tmux and the libraries for building Kuvo's Linux app already installed. Plans shows 50 GB of disk space for Small and Medium and 110 GB for Large.
- A paused or ended sandbox shows as away in the sidebar, instead of as ready to wake.
- A sandbox waits as long idle before it sleeps as its plan says; before, it was always fifteen minutes.
- A sandbox from Kuvo can be your main computer, so the Work Queue and your account keep working while your other computers sleep. When its plan ends, it hands the main role to one of your own computers as soon as one is on; a plan you cancelled hands it over in the last half hour, while the sandbox still runs, and if a plan ends suddenly, the sandbox is started once, only to hand it over, when one of your computers comes back.
- When one computer prepares an update, your other computers check for it right away.
- A notice on a page shows its explanation under its title, so a long explanation no longer squeezes the title.
- Your computers are now in Settings: each computer's Overview shows what runs there, its plan, its details and what you can do with it, and the sidebar marks only a computer that needs attention. The rail no longer has Computers; ⌃4 opens this computer's Overview.
- Adding a computer offers two ways: connect one of yours, or get one from Kuvo. A cloud button in the rail shows the plans, and once you rent a computer it lists the ones you rent. The offer at the sidebar’s foot can be closed for good, and checkout shows what you’re buying.
- Plans shows each size with its specs, its own count and its own button, so you can get up to ten at once. Changing a sandbox's plan uses the same cards, and Resubscribe brings back the same computer with its data; a plan that ended over a failed payment offers Update Payment instead.
- An ended plan's export line turns red only on its last day.
- A rented computer kept past its export window because it's still your main computer says so, and to open Kuvo on your Mac, instead of a day already gone.
- Conversations keep your place while new messages and command results arrive. Sending a message takes you back to the latest reply.
- Idle agents now gather routine wake-ups, watch changes and session reports into one turn. Your messages and failures still get through right away. Resume also restarts pending wake-ups. News deferred by the small model waits up to one more gathering window for the next prompt.

- When an agent can’t use your plan, you can sign in again or switch accounts or agents from the conversation. Accounts shows which plan is inactive.

- A restored skill stays in place even if an earlier Marketplace check finishes late.
- If you reinstall an older version of Kuvo, it stays in place until a newer release than the one you left is available.

- Bots and agents can now page through all their sessions on other computers, including those older than the latest 40.
- Choosing Always now covers matching tool requests that arrive while you answer.
- Outputs search finds pasted pictures after an interrupted import. If Kuvo can’t save a picture when you pin it, you can retry.

- Outputs opens faster in conversations with hundreds of pasted pictures. Kuvo lists the pictures while it adds them to the Library.

- When OpenCode resumes work after a background command finishes, the conversation shows what it does and any permission requests.

- Tool lookups show the search once in the conversation. Open a shortened search to read the full query.
- Kuvo’s browser keeps completed downloads until you delete them. Settings → Storage shows their size on each computer and lets you delete verified downloads.

- The model picker shows Claude’s own models again right after Claude Code updates, keeps its last known list when it can’t read it, and says plainly why when it has none yet instead of labelling its usual aliases “fallback”.
- Kuvo uses less memory when you scroll through pictures or switch conversations while pictures are loading.

- A used-up plan has a red ring. A missing or old reading stays grey.
- You can pin a plan before its first reading. The card explains a delay or refusal and pauses other pins while a change waits for the main computer.

- In Marketplace › Bots, you can start a new bot or bring bots over from another app while the list loads.
- Accounts stays up to date while a sign-in is being checked or a usage setting changes.
- Settings › Keyboard Shortcuts names the arrow keys that move between models and thinking levels.
- When only some usage limits are current, the card shows how many and how old each earlier reading is.

- Kuvo Account now shows a heading above your sign-in details and uses the same larger, outlined buttons as the rest of Settings.
- When a bot asks for an API key and Vault has none, you can paste it on the request, rename it and allow one use. The key stays out of chat.

- Pick a model, then choose how hard it thinks in the same picker. Press Enter or double-click a model to keep its current level. Settings › Agents uses the same picker for the fallback model and thinking level, without a second agent menu or access controls.
- When an integration call fails because the computer running your conversation needs you to sign in, choose Sign In under the failed step to open that computer’s row. The browser opens here when you choose Sign In on the row.

- Choose how Kuvo warns you about plan limits in Settings › Notifications. Each choice applies across your computers. Until you choose, each computer keeps its previous setting.

- When a session asks a bot that started it for permission or an answer, only the bot gets notified. You can still answer in the session.

- Type the share of a plan where Kuvo pauses before a limit, such as 65%, in Settings › Usage or for one bot or session on its Activity card, which shows how much is used and where it pauses, and says when a stricter cap applies. Waiting messages say whose cap paused them, and Send Now still sends one past it.
- When an agent asks several questions, click a question number to review or change your answer. Checkmarks show which questions you’ve answered.
- When the Vault or a move has to wait for a computer with an older Kuvo, Kuvo names it and says it updates by itself, instead of asking you to update it.
- The bell says when notifications are loading or unavailable before it can confirm there’s nothing to show.
- Marketplace no longer says there are no ready-made bots while it's still checking, or when the check failed. Its search stays in place, with your words, while bots load.

- A bot that has been quiet for a while stays in the Bots list on your other computers, however many newer conversations its computer has.
- If you turn on a usage cap while an agent is working, messages already waiting for it are held at the cap too, and go on in order after the reset.
- Open a usage warning from the bell or a system notification to see the limits for that account, even on another computer. The bell only shows Open when there’s somewhere to go.
- The model picker groups OpenCode providers under its mark and shows which provider you’re using. General models come first, with speed variants directly below their base model and specialized models last.

- Open Updates beside Restart to Update to see what changed and which version each computer runs. The green check waits for the open app and the computer doing your work.

- In Activity, change when one conversation summarizes or reset it to follow Settings. If the number exceeds the model’s limit, the card says so.
- The built-in browser reports your computer’s screen size and Chrome’s default notification setting to help sites recognize it during sign-in.
- Change permissions in the model card. The model shows a pencil for Accept Edits, an amber bolt for Full Access and a dot when it asks first for now.
- The lines under Favourites, Search and Reasoning in the model picker line up at every text size.

- If Kuvo loses its connection to Codex, Cursor, Grok or Antigravity for a moment while the agent keeps running, the turn goes on where it was instead of ending with an error.
- The browser panel shows sharper pictures when the browser runs on this computer. Clicks, typing and scrolling no longer wait for the next picture.

- A bot that has been quiet for a while stays in the Bots list on your other computers, however many newer conversations its computer has.
- If an agent’s process stops just as Kuvo updates, its turn now goes on after the update instead of ending as interrupted.

- If Claude Code, Codex, Grok or Antigravity stops and starts again partway through a turn, your answer to one approval or question is never used for a different one.

- Work automatically moved to In progress returns to its previous status when the last session working on it stops, keeping its progress note and any status the agent explicitly chose.
- Kuvo no longer replaces or removes a skill folder of your own in Antigravity because it has the same files as one an earlier release listed. Skills copied in by earlier releases stay until you remove them.
- A long run of steps in a conversation keeps one row with the right count while new steps come in and as you scroll up to earlier ones.
- A project from a Windows computer that has no name of its own shows its folder's name in the sidebar, not its whole path.
- Deleting a conversation also removes the agent's own earlier copies of it, left from when it started fresh. One another conversation uses stays.
- An update interrupted just as the new version starts is finished when Kuvo starts again. Before, it could be undone while the new version went on running.

- A ready-made bot with a face of its own keeps it in Marketplace, the same one New Bot shows.
- Websites in Kuvo’s browser open in the languages of the computer it runs on, in your order, and PDFs it saves use that computer’s paper size: US Letter or A4. A server without the app does this too.

- Reopened drafts keep attachments from disconnected drives. If a file is unavailable when you send, Kuvo names it and keeps the message unsent.

- If you close Kuvo while changing a sent message, choose Edit again on the same computer to continue where you left off.

- When you reopen Kuvo on the same computer, words you typed on a question card are there to edit if the question is still waiting.

- In the Vault, clicking an integration’s token opens it right there instead of taking you to Marketplace. Show reads a token kept on the computer you’re using, after Touch ID or your password where it has one. A token kept on another computer is shown in Kuvo on that computer. If the integration is signed out while its token is open, it closes.
- After Kuvo restarts, you aren't told again of a failure you were already told of, unless a turn went well since. A conversation you had paused no longer goes on saying it's at a usage limit after its turn fails at one, and messages that waited over a week say a limit reset only where they waited at one.
- If you change a bot's memory while it's working, or put back an earlier version of it, the bot is told with its next message.
- A bot that was moving to another computer during an update keeps what Claude Code had saved for it.
- If Kuvo sees an edit to a bot's memory while bringing over Claude Code's files, it keeps the edit and tries again later.
- Claude Code no longer answers a finished background task a second time when Kuvo updates right after its first answer.
- When you open an integration’s sign-in for one computer and then for another, the sheet stays on the one you opened last, even if the first is slow to answer.
- In the Vault, clicking an integration’s token opens it right there instead of taking you to Marketplace. Show reads a token kept on the computer you’re using, after Touch ID or your password where it has one. A token kept on another computer can’t be shown here, and says which one keeps it. If the integration is signed out while its token is open, it closes.
- When Kuvo takes several minutes to start on a computer, agents at work there still get their Kuvo tools once it’s ready.
- A computer whose copy of the Work Queue had fallen out of step catches up as soon as your main computer restarts, and isn't counted as having a change it doesn't have.
- When a connected service can't list its tools for a moment, agents get them back once it answers, without you changing anything.
- New Folder… is now also there when you add another computer’s folder in Create Project, and when you choose a folder as you set up Kuvo. The folder is made on that computer and opens, ready to use.
- The Work Queue's Owner filter lists you, your bots and coding agents once each, not every session. Choosing a bot also finds the items its sessions worked on.
- On a usage card, reset times follow the time zone you chose for your computers, and count down while the card is open.
- On an open Work Queue item, how long ago each comment and change was stays right while you read.
- A Work Queue title or description you’re writing stays in its field when it can’t be saved, so you can save it again.
- Deleting a skill from all your computers no longer takes a different skill of the same name that one of them keeps as its own.
- Vault warns you if a saved value changed while you were editing it. It keeps your draft so you can check it and save again.
- If the Vault requests your bots left waiting can't be read after a restart, the bell and those bots' conversations say so instead of showing none, and the saved requests are left untouched.
- Unfinished answers in conversations and group chats survive a temporary failure to read the conversation.
- Refreshing Antigravity usage updates every limit it reports. Limits you hadn't used yet, or whose reset time shifted by a second, no longer stay grey with an old time.
- You can preview and install larger GitHub skills, including from a link to a file inside the skill. Your other computers get the full skill when they update.
- The usage ring no longer shows an account as having room when one of its limits has reset and hasn't been read since. It stays grey until that limit is read again.

- What Grok keeps running in the background is now listed under its conversation’s Processes. Ask Grok to stop a task by its ID.

- In narrow conversations, the usage limit label shortens so you can read when work resumes.

- In narrow conversations, the usage limit label shortens so you can read when work resumes.
- Marketplace no longer offers to add an integration you already have, or shows too low an Added count, when you open it just as your main computer answers after a start or a lost connection.
- If a bot writes one of your saved Vault values in its reason for asking for something, like a password, the request, the bell and notifications show dots instead. While the Vault can't be read, what it wrote is left out.

- Subagents that Antigravity starts can use the Work Queue, as the conversation that started them can.
- A tool of another MCP server that has the same name as one of Kuvo's is no longer taken for Kuvo's own.
- A subagent keeps going, and keeps everything it wrote, when its conversation can't be saved for a moment because something else is using it.
- Agents get the Work Queue in shorter pages and can page through long descriptions, notes and history.
- Codex can pick up session reports and wake-ups while it waits for your answer. Your question stays open.
- A conversation you start on another computer opens even while the sidebar is catching up.
- If a computer refuses live updates, the latest messages stay visible alongside the error.
- A conversation you start on another computer opens even while the sidebar is catching up, and so does a side chat beside one.

- Agents get the Work Queue in shorter pages and can open any item for details.
- Files you name while writing a message keep their names beside what you said about them once it's sent and when you open the conversation again. Their tiles show each name cut only once.

- When an agent asks several questions, use the arrows beside the question count to go back and change an answer before sending.
- Marketplace checks for new integrations, skills and bots daily and when you open it. You can keep browsing offline, and what you’ve added stays in place.

- While a computer's Kuvo is starting, the Work Queue says it's loading instead of showing an older list and counts as current, and the dots in the sidebar's icons show as last checked until Kuvo counts again.
- Providers you're signed in to with OpenCode stay in place in Accounts after a change or while they're read again. One that takes long says “Checking…” in its row.
- While a computer's Kuvo is starting, the Work Queue says it's loading, once, instead of showing an older list and counts as current, and comes back by itself without asking you to try again. The dots in the sidebar's icons show as last checked until Kuvo counts again.
- When a sign-in takes too long to check, Accounts shows the last known account without offering changes. Other accounts stay available while Kuvo checks again.
- When a sign-in takes too long to check, Accounts says so in one line with the last known login or key, without offering changes. Other accounts stay available while Kuvo checks again.
- Bots and sessions that list their sessions or the agents they can reach now get a short list: what's working, asking, failed or active in the last day, and a line for the rest. Older ones are still found by name, by asking for all of them a page at a time, or by writing to them by name.

- In Settings › Advanced, Show Logs opens recent Kuvo logs from the selected computer. Save a Copy… saves them on the computer you’re using.
- A Mac’s Overview now shows the last saved device setting or says when it’s unknown. Check Computers to see which computers are connected.
- When you view another Mac’s Overview, Settings now explains how to stop Kuvo from that Mac’s menu bar, even with no app window open.
- Open System Settings for a Mac's Files, Screen Recording or Accessibility now works from your other computers, even when that Mac has no Kuvo window open. It opens the pane on that Mac's own screen and tells you what to turn on there, which you can do at the Mac or through Screen Sharing. When it can't open there, for example because nobody is signed in on that Mac's screen, each permission simply shows Allowed or Not allowed.
- You can sign up or sign in from Settings › Kuvo Account without choosing a plan.
- Marketplace now has room to share 20 full-size skills across your computers, even if you already installed one.
- Agents now get current settings names and guidance for showing files. Kuvo no longer tells them it can display interactive widgets or Mermaid diagrams.
- Help explains how to install Kuvo on macOS, Windows and Linux, find bots in the Marketplace and manage wake-ups and watches in a bot’s conversation.
- Pages in the browser panel no longer show green stripes or doubled text.
- A Work Queue item's page no longer repeats its number above the title (it's in the bar at the top), and the title now starts level with Properties.

- Add forms in the Vault no longer repeat a field’s title under it while it’s empty. Warnings, and help about who can read an item and where it’s kept, stay.
- When a bot asks the Vault for one kind of item, such as an API key, its card offers only items of that kind, never a website sign-in. If you have none, the card says so and that Give… under Waiting for You in Settings › Vault adds one and gives it to the bot. The bot is never told you gave it nothing while its card is still waiting.
- Kuvo now leaves out 6to4 addresses from analytics because shortening them still reveals a full IPv4 address.
- When a site asks for a passkey, Kuvo’s browser explains how to sign in another way. If an agent is waiting for your help on that site, the same guidance appears in the conversation.
- Switching computers in New Bot keeps your form in place while the model picker reads the new computer’s models.
- New Bot’s model picker now has Reasoning, as in a conversation and in a bot’s settings: the bot starts at the level you pick.

- If Kuvo Account refuses to start a checkout, Plans now says why: you already have one open, or you've started too many in the last hour.
- Linking a conversation to a fourth Work Queue item keeps all its earlier links, even across queues.
- A long message an agent sends to a conversation on another of your computers now arrives whole, instead of losing its end. A computer still on an older version gets a message saying where it was cut.
- Disconnect in Accounts now removes the selected OpenCode provider’s older sign-ins and API keys too.
- When a coding agent’s update fails, Accounts says why again, without the updater’s raw output.

- The usage card for an agent with several plans keeps one height while it's open: each plan is one line, and clicking one shows its details underneath. The card no longer jumps or closes under the pointer.
- In a short window or at a large text size, the usage card for an agent with several plans stays inside the window: the list and details scroll while the title and buttons stay in view.
- In a short window or at a large text size, the usage card for an agent with several plans stays inside the window: its list of plans scrolls in the room there is, and the details under it stay in sight.
- The usage ring shows the limit that controls what’s left. When an agent has several accounts, its ring follows one with room or the one that comes back first. You can choose which account the ring shows with the pin at the end of its line in the usage card, and that choice follows you across computers.
- When an agent wakes up, you can copy each reply separately. Notes that woke the agent no longer appear between replies.
- Earlier messages stay steady as tools start and finish. Queued wake-ups stay in the queue until they enter the conversation.
- Create Bot saves the job you entered and starts the bot on it right away, leaving the composer empty.

- A browser tab in the side panel keeps its page’s title once the page loads, instead of switching to the site’s address. A page that moves on as soon as it loads still appears in browser history.
- Lists, conversations and wide content scroll again without bars along their edges.
- A command's output no longer opens by itself while an agent works: each command stays a closed row showing whether it's running or failed, and its group's line says what's running. Open one to see its output; it stays open as it prints, and no other opens.
- Claude Code now lists Kuvo skills under the `kuvo` plugin name.
- A conversation clears Working and Stop when its own turn ends, even if other sessions are busy. A lead gets the reply then, with a list of what’s still running. Claude Code’s watches on task output no longer count as separate commands.
- Codex usage now follows the reset time set when you start using your plan. Agents report when current usage is unknown instead of quoting an old percentage.
- Switching agents keeps recent work and earlier decisions in view. After substantial changes, Kuvo can start a fresh thread within the same conversation to avoid sending a long, outdated history again. That includes conversations from older versions that you haven’t opened since updating.

- On a Mac, stopping an agent reports its exit even when its subprocesses are shutting down at the same time.
- Each usage ring on the rail is grey only when its own numbers are old: a current 5-hour keeps its colour beside an old week, and a ring greys when its numbers stop being current even while the computer is offline. Bringing Kuvo forward or waking the computer asks for fresh numbers.
- New Bot and Marketplace use one list of ready-made bots. Marketplace’s Agents section is now called Bots. The previous suggestions have been removed ahead of a new curated list; bots you already made stay as they are.
- Group chat leads hand out work in their own turn without an extra prompt or reply. Passing is explicit, so an ordinary message that starts with “PASS” stays in the group.

- Pending requests stay in the bell without repeat notifications. In a group chat, you can answer a bot on another computer. Number shortcuts appear only when its card has keyboard focus.
- A conversation on another computer no longer goes back to Working just after its finished reply is read.
- A message handed to an agent that never starts it no longer keeps the conversation working forever. It ends with a retryable failure and Send Now does not report a queue-save error.

- Each notification in the bell says when it came (“2m ago”). Clear All leaves what still needs your answer and updates that are still running, and Update All at the top starts every available update on every computer at once.
- Each row in the bell is at most two lines: a long line ends in “…” and its time is never cut, and the agent’s icon stands beside both lines.
- The bell is calmer: each row's button is outlined and only Update All is filled; every row's icon is the same size; and an update's second line is its computer and when, with the new version in its title and no longer the old one beside it.
- Settings › Storage frees space right where you look: Clean Up removes the worktrees that are safe to remove and deletes archived sessions, each with its size, saying first when changes kept to restore a worktree go too. Anything that changed since it asked stays. Outputs has its own card, with Clear… for older versions and how much of them to keep, and the rows that only sent you to another page are gone.
- A computer's Settings tabs no longer shift while they load: each tab appears whole, with a quiet "Reading…" if it takes a moment and Try Again if the computer doesn't answer. Versions and sizes still being checked fill in beside their rows.
- Settings › Keyboard names the model picker's own keys as the picker's: “Pick the highlighted model” and “Pick row 1–9”, apart from Choose model while writing a message.
- A computer's Browser, Advanced and Clock settings use curly apostrophes like the rest, and the Clock no longer says “It's  now.” when a time zone's offset isn't known.
- Mac updates, short-lived commands and interrupted OpenCode service cleanup no longer wait on processes that have already exited just because macOS has kept their exit records.
- Keyboard shortcuts such as ⌘⇧L work again right after you pick an option in a set of buttons, like Light or Dark in Appearance.
- The app no longer grows to gigabytes after days of pictures: pictures you've scrolled past or conversations you've left give their memory back, and come back as soon as you look at them again.
- Tables in a message keep their columns readable and scroll sideways when the chat is narrower.
- A bot’s Delete Bot now sits under a Manage Bot heading.
- Computers answer sooner after a restart or update, even with a large Work Queue. Its items and counts wait for the saved work to be read instead of showing an empty queue.
- The computer’s command-line launcher no longer tries to restart the old engine. It points to Restart in Settings instead.
- The computer’s command-line launcher no longer tries to restart the old engine. It points to Restart in Settings instead. If Kuvo cannot start its background keeper, the launcher reports the failure and keeps its startup log.

- Kuvo Help puts the Windows Accounts menu ahead of unrelated plan controls when you ask where to see your accounts.
- A message sent directly to a conversation during a move now says it is held, rather than that its computer is unavailable.
- Moving an earlier Mac installation now checks that its recorded background keeper is really Kuvo before asking it to stop.
- Successful background task results that Claude Code leaves for Kuvo to deliver gather with routine news, rather than each taking a separate turn. Native continuations and failure notices still go on without waiting for the gathering window.

- Moving an earlier Mac installation no longer mistakes folder names for running workers or password handovers.
- Computers now provide consistent file-size and relative-time wording for the Library, Work Queue, group chats, subagents, wake-ups and file cards.
- Sizes and times read one way across the app (“2.5 MB”, “3h ago”, “in 3h”). A usage limit counts down in two units from an hour on (“Resets in 2h 30m”, “in 1d 4h”) and in minutes under it (“25m”).

- Using a found OpenCode key now answers if OpenCode is missing or slow to start, instead of leaving the request waiting.
- A bot’s Vault request stays open when its turn stops waiting or its computer restarts. It can be answered later or withdrawn by the bot; a waiting request no longer drops out of the bell after ten minutes.

- Kuvo can hold new turns at a share of a plan’s 5-hour or weekly limit, with defaults, account caps and conversation overrides. Waiting messages go on after the reset.
- Pressing Stop just as an agent finishes no longer says it couldn’t stop. What waits stays paused as usual.
- Pressing Stop just as an agent finishes no longer stops the message that goes next. If that message had already started, it runs to its end, and the rest of the queue stays paused. The same for conversations on your other computers.
- Kuvo no longer makes daily backups to another computer. Existing backup files stay where they are, and safety copies before updates or moves remain. The Vault exports readable Bitwarden JSON (except files), and imports sign-ins, notes, API and SSH keys.
- After Stop and Resume, or rearranging messages during a turn, the agent takes waiting messages in the order shown in the queue.

- Agents reading many Work Queue items in parallel no longer lose track of running tool calls as newer steps appear in the conversation. The same fix keeps a running browser sign-in recognizable to the Vault.
- Bots and sessions can have different automatic summary limits in Settings, and a conversation can have its own limit. Enter a token count instead of picking from a list; a conversation’s own choice stays even when Settings change.
- Routine wake-ups and successful session reports that arrive close together go in one turn, rather than starting a turn each. Messages you send and failure notices do not wait for that gathering window. Where a small model is available on your coding agent's account, it first checks if routine news needs a turn at all. News that doesn't still goes with the next message; an uncertain or failed check wakes the agent as before.
- An update waits when an earlier updater is still running or its process cannot be checked. A Mac’s Helper from an older release is still recognized after a switch, including when started with a different program name.

- Kuvo’s OpenCode servers listen only on the computer they run on. On startup Kuvo clears its interrupted OpenCode sign-in, transfer and compatibility-check servers, without touching OpenCode servers you started yourself.
- Usage rings keep their colour through normal idle readings: each account is checked on its own 15-minute schedule, and a reading lasts up to 30 minutes unless its limit resets, its sign-in expires, its computer is away, or readings keep failing. A single timeout or rate-limit response no longer turns a current ring grey.
- Computers now prepare their Settings tabs in one answer, with separate timed-out sections, storage measurements and coding agent version readings that can arrive later.
- Coding-agent account names follow current plan readings and distinguish sign-ins by login or label. Where the agent is already shown, the shorter account name leaves room for the login, and a name too long for its place loses its plan before its login. A model found by searching the model picker says its account or provider on a second line.

- In the desktop app, loading, couldn’t-load and empty states look and act the same everywhere: one loading line, one **Try Again** (with a spinner while it runs and “Tried just now” after it fails again), and one empty state. The skill editor no longer opens on a blank page, and the Library says it’s loading instead of showing an empty state. Bots, Computers, the Work Queue, Settings, menus, first run, the picture viewer and picture tiles now use them too, and the titles of these states follow one capitals rule.
- Menus and lists that couldn’t be read (Move to…, Bots, a bot’s sessions, Computers, the Work Queue and its search) have a **Try Again** that reads them again where they are, instead of asking you to reopen them.
- Popovers, dropdowns and dialogs are drawn alike across the app: one raised card for whatever opens beside what you clicked, one look for a choice of one, and one frame for dialogs and confirms. Some corners and edges change slightly to match.
- Small marks look the same across the app now: tags and labels, status dots, the circles around faces and initials, progress bars, the › beside a section that opens, tabs, and folder paths. Long paths and file names are shortened the same way everywhere, keeping their start and end. Some sizes and edges change slightly to match.
- A project kept without a name (as one moved from Kuvo Code 0.7.2 can be) is shown by its folder's name everywhere. Before, some places, like archived sessions' groups and what a bot was told about other sessions, showed it with an empty name.
- Dialogs and pick lists look the same across the app now: one frame, with the title, × and buttons always in the same places, and one list for picking (quick search, the model picker and its accounts, sign-in choices, Link Item). A Marketplace sheet names the app or skill it’s about once, at the top. Some sizes and edges change slightly to match.
- Every screen uses the same rows, headings, dividers, cards and warnings as Settings: Computers, Bots, bringing bots over, first run, the Marketplace, the Library, Insights, Plans, the Work Queue, group chats, the side panels and the conversation's notices. The Marketplace's and the Library's sidebars look like the other sidebars, and what went wrong is said the same way everywhere. Create Project's folder list is the app's one pick list. Some sizes, edges and shadows change slightly to match.

- Settings' buttons are larger and easier to read, and say where they lead: › opens a page under this one, ↗ goes somewhere else. One that removes something is red, and one that can't be used fades only its words and outline. The labels are shorter where the row already names the thing ("Delete…", "Remove…", "Remove Kuvo…", "Copy"). Every card in Settings now sits under a heading, and an empty list says so in its own row.
- Adding to the Vault (an API key, a sign-in, a note) saves even when something else in the Vault changed while the sheet was open. Before, the sheet could say “It changed since you read it.” and keep Save off, however often you tried. An item edited in Settings while it changed elsewhere is read again: what you typed stays, a line says which fields changed, and Save works again.
- In Settings › Vault, the integration tokens line is the last row of Items, and Pause Agents' Use is under its own heading, Agents' Access.
- Settings › Appearance › Show in Sidebar shows each area's icon from the left sidebar beside its name.
- Antigravity runs only on Google's agy now. An Antigravity account still on Google's earlier agent is signed out at this update, and Kuvo removes its copy of that agent; sign in again in Settings › Accounts (Kuvo installs agy there if it's missing). Its conversations go on with agy at your next message. Your own Antigravity app and `~/.gemini` aren't touched.
- Choose a Folder… has New Folder…: type a name and the folder is made on that computer, in the folder shown, and opened, ready to choose. A name that's already there, or one with / in it, says why right under it.
- A Claude Code reply is no longer followed by a grey "Claude Code carried on by itself." line. A subagent it left running asking to use a tool after the reply was taken for a new turn of its own, which then sat open and said nothing. A turn an agent really does begin by itself (after a command it left running ends, say) now shows its reply like any other, with no line before it.
- One Antigravity account signed in on several computers shows as one row in Usage, with each limit from its newest reading, instead of a row per computer.
- On a usage card, limits of one group are listed under its name ("Claude and GPT", then "5-hour" and "Weekly"), so their names are never cut to look alike.
- Coming back to Sessions from another area shows the conversation you had open. Before, when another conversation had a new reply meanwhile, Sessions opened that one instead. Pressing Sessions again while you're in it still opens a new reply the sidebar doesn't show.
- Another computer's project in the sidebar has its + too: it opens New Session set to run on that computer, in that project. While that computer isn't answering, the + is off and says why as you point at it.
- Picking another computer under Runs on in New Session moves the project to that computer's own project of the same name (else its newest), and so does opening New Session again. Before, it could keep this computer's project, and sending failed with "There's no project called … on" that computer.
- Kuvo no longer reads Antigravity's sign-in or sends it to Google to read its usage, for accounts signed in with its earlier agent too: every Antigravity account is read from Antigravity itself, on your computer, while it runs (or on ↻).
- Agents are handed fewer of Kuvo's tools at every step: the Work Queue's main tools, messages, reading a conversation and plan limits (and, for a bot, starting sessions, showing files, answering its sessions and wake-ups), with one tool that finds the rest and one that runs them. Agents other than Claude Code sent every one of Kuvo's tools with each step, about 6,600 tokens; now it's about 2,300 (3,700 for a bot), which leaves more of their plans and context for the work. What each tool does is unchanged, and a tool run this way shows in the conversation as itself.
- When an agent finds and runs one of Kuvo's tools, the tool's own permissions still apply, and Always remembers only that tool. Its permission card names that tool, and tool searches show as a lookup.
- Insights counts an Antigravity conversation's tokens and cost once: each of Antigravity's model calls is put on the message it answered. Before, all of a conversation's calls were put on its first message and its later messages were counted again on top, so Antigravity's totals read up to about twice too high.
- ↻ on Antigravity's card reads its usage even while Antigravity isn't running: Kuvo opens it for a moment without sending anything, reads what's left of each limit, and closes it again, leaving no conversation behind. While it reads, the ↻ turns; if it can't read, the card keeps its last numbers and when they're from.
- Antigravity (Gemini) sessions can use Kuvo's tools again: the Work Queue, the Vault, messages to other sessions and the rest. Before, they were refused with "Only a conversation's own tool call can use Work Queue tools, and this one isn't running in it", and Kuvo's tools showed as commands or under odd names in the conversation.
- A command an Antigravity session leaves running in the background keeps running: the session shows as working until it ends, and Antigravity hears its result and goes on. Before, Kuvo stopped Antigravity a few seconds after it said it was waiting, the command with it, and the session said it had finished.
- A subagent an Antigravity session starts (a reviewer, say) gets to finish: the session works until the subagent reports back and goes on with what it said. Before, Kuvo took its "Waiting for the reviewer" as the end, stopped Antigravity and the subagent with it, and the session's report said only that it was waiting.
- An Antigravity session no longer keeps a processor core busy for as long as it works.
- When Antigravity stops at a Gemini or Claude and GPT limit without saying when it resets, Kuvo reads the reset from Antigravity itself while it still runs: what you send meanwhile waits, the conversation says when it goes on, and it's sent by itself then, as with Claude Code. Before, it was tried again after a quarter of an hour, then less and less often.
- A usage reading taken while Antigravity runs now shows in its level's colour for up to 30 minutes, on its ring and its card, instead of going grey after the next check finds Antigravity stopped. Once it's older, its card says why: Antigravity's usage is read only while it runs. The same holds for a reading a conversation brings in, for any agent, when Kuvo's own check fails just after it.
- A message you send to an Antigravity session while it waits on a command it left running reaches it at once, whether you press Return or Send Now, and it answers while the command goes on. Before, the message waited until the command ended, which could take many minutes.
- Antigravity conversations are summarized: when you ask, and by themselves once they pass "Summarize long conversations at" (400k tokens unless you changed it), as Claude Code, Codex and Grok conversations are. Before, Kuvo said Antigravity couldn't summarize on request, and a long conversation went on whole, each step costing more of your plan. A summary you ask for of a Grok conversation also shows once, not twice.
- A thinking level you pick partway through an Antigravity conversation is the one Antigravity uses from your next message, and so is the one you picked after you change its model. Before, Antigravity kept the level the conversation started with (or the new model's own), though Kuvo showed yours.
- An Antigravity conversation's tokens and cost are what Antigravity says it used: what it read from its cache apart from what it read anew, its output and its thinking, once per message. Before, each of its steps counted the whole conversation again as new input, so its tokens and cost read several times too high.
- The to-do card over the composer is gone, with its count in the sidebar and in Bots. An agent's own to-do list stays inside the agent: in the conversation it's a step like any other ("Updated its plan"), and Kuvo no longer adds a to-do reminder to the messages agents and bots get, which saves tokens in every turn.
- When a bot needs you while it answers in a group chat (to run a command, a question, or something from the Vault), its card shows in the chat above the message field, under its name, and is answered there as in its own conversation. Answered anywhere, it's gone everywhere, and the chat keeps one line saying what you chose. The chat's row and the bell say it's waiting on you, and the notification opens the chat.
- A message that fails at a usage limit is no longer sent again at once, for any agent, even when the limit says it reset or Usage says it's over: Kuvo waits at least a quarter of an hour, and longer after each try that fails again. Messages that waited weeks in a conversation from an older Kuvo aren't sent by themselves: they wait for you. Before, such a message could be sent again every few seconds without end, and its bot's row in Bots flickered.
- A conversation that stopped at a usage limit and then ran again and went through (a message sent just as it stopped, for one) is no longer shown stopped at that limit afterwards, and its next messages aren't held for it.
- An agent that went on by itself, after a command it left running in the background ended, no longer gets its own replies from then again with your next message, introduced as if the conversation had begun with another agent. That used up its plan and room on what it already had. An agent that takes the conversation over is still told them.
- A message you send to Claude Code while it works, then press Stop just after, is told to Claude Code with your next message if it never got to it. Before, it could be left out, though it showed in the conversation.
- A session a bot started that fails, or fails again at the same limit, no longer marks its bot as having finished something new or plays its finished animation; the session's own row says it stopped. You're told of the same failure once, not on every try, and so is the bot.
- A bot or session is shown at work only while an agent is doing something: its turn, a subagent's, or a session it started. A command it left running in the background no longer keeps its row, face, dot, count or spinner busy, on any of your computers; the command stays under Processes, and it's at work again when the command ends and wakes it.
- A bot whose session was stopped by a usage limit after its report is told that the follow-up failed, once, and never gets the earlier report again as if it were new.
- On a Mac, Kuvo updates its app the way it does on Windows and Linux: the new version is downloaded and checked in the background, Restart to Update in the title bar opens it at once, and otherwise it's there the next time you open Kuvo. If it doesn't open, the version before comes back by itself and says so. If your account can replace Kuvo in Applications, it can update Kuvo without a password even when another account installed it. If only an administrator can change Applications, Restart can ask for an administrator’s password. If Kuvo can’t verify that the copy is protected, it keeps using the usual updater. Macs still on 0.7 or an older beta get here through the usual update first.
- Sessions a bot starts are no longer told to review their own work with extra reviewer agents, which cost tokens on every task. A bot that wants a review asks for it in the task.
- When a bot asks for a sign-in, key, file or note from the Vault, the request is in the bell and sends a notification, like the other things that need you, and opens its conversation to answer it. It goes from the bell on every computer once it's answered anywhere, or the bot no longer waits. It names the bot and the item, never a value.
- Kuvo's help has a page on the Vault: adding each kind of item, who can use it, a bot's requests, importing from a password manager, backups, and what it protects.
- When something needs a newer Kuvo on one of your computers, Kuvo says so and that the computer updates by itself, rather than asking you to update it there. Other messages no longer send you to another computer for what can't be done from it: a renamed computer, a moved conversation, a Work Queue item, Marketplace changes while your main computer is away, or a bot for another computer.
- Kuvo's own help, which bots and agents answer from, names only places the app has: an MCP server is added in Marketplace › Integrations › Add Integration, and Settings is described as it is now, with each computer's tabs.
- An integration you've added that isn't signed in on this computer says Sign In on its button. Before, it said Connect, like one you haven't added.
- Marketplace › Integrations shows the integrations you added right away, and offers to add one only once your main computer has confirmed the list. Before, after a computer woke or when the main computer was slow, everything could look gone ("Added 0"), with Connect offered again, though agents could still use them. While the list is checked the page says so, and if the main computer doesn't answer it says that, with Try Again, and adding waits for it. Connect on an integration that's already added opens it instead of signing in again.
- The Work Queue's sidebar has a No Label row under Labels, with how many open items have no label, so the labels' counts and No Label add up to All Items. Clicking it lists those items. Agents that add an item without a label are told so, with the labels there are.
- In a side chat, Sign In, Install and Add Key on the model work as in any conversation, and a side chat beside a conversation on another of your computers sends through this computer, as that conversation does, so a message waits safely while that computer is away.
- Each side chat's tab is named after its conversation, as any session's title is set, instead of all saying "Side chat". A new one says "Side chat" until it has a title.
- Moving a conversation or a bot to another of your computers takes its side chats with it, whole and in the same order, and their tabs open beside it there. If one can't go yet (it's working, or its coding agent isn't on that computer), the move says so before it starts and nothing moves. Deleting a conversation also deletes a side chat you started just before.
- When an agent reaches its usage limit, what you send it meanwhile waits with the messages from other agents and wake-ups, in the order they came, and goes by itself once the limit resets, also if Kuvo restarts in between. Before, a message you sent started a new try that ended at the limit again. Send Now still sends one at once, and changing to another account, or to another model when the limit was that model's, sends them right away.
- Messages that waited at a limit aren't sent by themselves into a conversation whose folder is gone, or after more than a week: they wait for you.
- When the limit doesn't say when it resets, Kuvo tries again after a quarter of an hour, then less and less often. It never tries by itself on an account that could cost money.
- Antigravity reaching its limit partway through a turn now stops it at the limit, as it does at a turn's start. Before, its notice showed as an answer.
- A message from another agent that's waiting for the agent's next step shows who it's from, as other agents' messages do. Before, it looked like one you wrote.
- A conversation stopped at its usage limit says so in one line, such as "Usage limit reached · Claude Code · Max · goes on at 15:11", that opens to the agent's own words. Over what waits, the same line counts down ("Goes on at 15:11 · in 2 h 18 min") beside Send All Now. When Kuvo won't go on by itself, it says it waits for you and why, and once it went on, the line says "went on".
- A conversation stopped at its usage limit with nothing waiting now goes on by itself when the limit resets.
- Failed steps of one kind in a row show as one line, such as "Read 6 files · failed", that opens to each step and why it failed.

- A notification whose first sentence ends in "…" arrives. It used to get lost.
- A session or bot at work while Kuvo updates keeps its Kuvo tools. Before, until its turn ended it lost the Work Queue, the Vault and your integrations, and was given a bot's tools instead.
- Skills you added in Marketplace before skills were shared between computers, ones from GitHub too, now reach all your computers by themselves. Where two computers have different skills of the same name, both are kept: the list says "Only on" the computer, and the skill's page says which computer has which.
- Agents and bots are told to use a skill you added when it fits the task, without being asked. A bot that starts a session can give it the skills to use, and a skill an agent uses shows in the conversation.
- A skill you removed in Marketplace is hidden from Claude Code too, even where Claude Code has its own copy. Its files stay where they are.

- Asking a computer that has only just started for something (a conversation's outputs, a search) is answered, instead of waiting 20 seconds and then showing only this computer's.
- Moving a conversation to a computer that has only just started waits for its coding agents to be ready, instead of being refused with "The engine on … isn’t running".
- A computer whose Work Queue stopped changing (changes made there were confirmed but never showed, and new items couldn't be opened) catches up again on its own once the main computer has this version, even while it still runs the one before. The main computer no longer starts its count of changes over while it keeps the queue, which is what left the others behind.
- Send Now, reordering the queue over the message box, moving a conversation and answering an agent's question no longer fail with "operation would block" while something else is being saved to that conversation: they wait their turn.
- Asked where to sign in to a coding agent's account, an agent using Kuvo's help gives the steps that do it again: Settings › your computer › Accounts › the account › Sign In.
- Removing a project on another computer that has only just started now says it's still starting and to try again in a moment. Before, it said that computer needed a newer Kuvo. Restoring Work Queue labels from a main computer that's still starting says the same, instead of asking you to update it.
- Edit (the pencil on a message you sent) now works in a bot's conversation and in a chat, as in a project. The conversation goes back to that message and your new words go out; the agent no longer knows what came after. Files stay as they are, as Kuvo keeps earlier copies of files only in a Git repository. A message from another agent, a wake-up or a note from Kuvo has no pencil, and neither does a message from before the agent summarised the conversation, in a project too. A letter from another agent or a wake-up that was waiting its turn when you edit now still waits, after your new words; before, it was dropped with your own waiting messages.
- A bot has one memory, the same with every coding agent: its MEMORY.md, which Kuvo now gives it as its conversation starts (up to 8 KB), after it's summarised, after a move and when it changes agent, and its memory folder for details. Claude Code no longer keeps a second memory of its own for bots, and Codex's and Grok's are off for bots too; your own sessions keep theirs. What Claude Code saved for a bot since early December is brought into the bot's memory folder once, with nothing in Claude Code's folders changed, and the bot is asked once, with its next message, to sort it. If you change a bot's memory while it's idle, it hears about it with its next message. A bot's whole memory now goes into backups and comes back with a restore, and its memory folder keeps earlier versions.
- When something an agent left running ends and it writes again by itself, that's a reply of its own, under a line saying what ended. Before, it looked like the last paragraph of the reply before it.
- A change to a big Work Queue is no longer put off with "isn't ready to take Work Queue writes yet (it may be restarting or busy)". The computer that keeps the queue holds its items in memory and reads only the item a change touches, where it read every item three or four times for each change (on a queue of 1,500 items, seconds each time). Changes from the app, from agents and from your other computers take their turn one after the other; only another program holding the queue, as a Kuvo that's updating, can still make one wait. A backup no longer holds the queue while it copies the attachments.
- Settings › Vault is one page for everything you keep there. Your sign-ins, API keys, SSH keys, files and notes are one list, A–Z, each with an icon for its kind and only what isn't usual beside it (Asks first, 2 bots, Only on This Mac); a long list can be searched and filtered by kind. Add… adds any kind, and you choose who can use it as you add it: My Bots, only some of them, or nobody for now. When a bot asks for something, Give… opens the right sheet with its name filled in and only that bot chosen. On the computer whose Vault it is you can import sign-ins from a 1Password, Bitwarden, Vaultwarden or Proton Pass export, back the Vault up to one file locked with a password, and restore a backup. Integration tokens fold into one line, and a paused bot waits for you at the top. Imported sign-ins are never open to more bots than you chose, not even for a moment.
- A session's report always reaches the bot or agent that started it, whole. Kuvo no longer starts another turn for a command or subagent that ended while Claude Code was still working on its reply, as Claude Code had already passed its result on. A reply the session gives later on its own, when something it left running ends, comes after the report, marked as later. Before, that later reply was sent in the report's place. A message sent while the session was busy, which waited for its turn to end, now gets a report of its own, rather than one report covering both.
- Bring Your Bots Over: when the Vault refuses a key you add (it changed, or its files were changed outside Kuvo), the Add Key sheet stays open and says why. Before, it closed as if the key were saved, and the bots still had none.
- After an update, the note about anonymous usage data now shows without quitting and reopening Kuvo, once What's New is closed. Before, an app that opened while Kuvo on the computer was still finishing its update never showed it until the next launch. Whether Kuvo shows in the menu bar is read again then too.
- A computer that can't reach Kuvo's release feed no longer shows "can't update" while it runs the newest version your computers have. It says so only once another of your computers has a newer version, and then says why: it can't look up the feed's address (check its DNS settings), can't connect or gets no answer in time (check its internet connection), or the feed answered with an error (it tries again by itself).
- A bot at work no longer shows "Stopped on an error" or "Hit a usage limit". A bot shows it stopped only when its own conversation's last turn ended that way and hasn't run since; a session it started that failed shows on that session, and a bot whose model is retrying shows as at work. The same on your other computers.
- The Kuvo app on Windows and Linux now updates itself, together with Kuvo on that computer. A new version is made ready in the background. It opens when you press Restart to Update in the title bar, or the next time you open Kuvo; Kuvo never restarts by itself. If something you typed would be lost, it asks first. If a new version doesn't open, Kuvo goes back to the one before by itself and tells you, and agents keep working.
- What you typed and didn't send in a conversation, a side chat or a group chat is still there after you close Kuvo and open it again, after an update, and after a crash. On the Mac too.
- Bots and other agents can use an API key, a file or a note from your Vault in a command, on every computer and with every coding agent: the key or note goes in the command's environment, a file as a private copy with its own name that's gone when the command ends. The same rules as sign-ins apply: who may use it, asking first, Pause (which also stops a command using it) and the Vault's activity. The command also follows its conversation's mode: in Ask First you're asked once, on one card that shows the whole command and every item it gets; Settings › Permissions Blocks refuse it in every mode. A sign-in is never handed to a command unless you turn off its Only for Signing In (it shows on again where you turned it off before, since until now it changed nothing). A new key, file or note may be used by My Bots unless you choose its bots as you add it. An agent that may use a value can read it; Kuvo hides values in what the command prints so they don't land in the conversation by accident. Files are kept up to 700 KB.
- The Vault’s cards in a conversation now offer Always Allow (Always Give) themselves, where an item asks first: the app makes sure it’s you first, with the same check as showing a value, or allows it at once on a computer without one. Until now it was left to the iPhone app. A long command on its card wraps rather than being cut off at the card’s edge.
- Showing a saved value in the Vault (a password, a key, a note) first asks Touch ID, an Apple Watch or your Mac’s password, or Windows Hello on a PC where it’s set up, naming what it’s for (“show the password for Stripe”). One approval lasts five minutes in the app and ends when the screen locks or the app quits. Cancelled, nothing is shown and nothing is said. On a computer without such a check (Linux, a PC without Windows Hello, a Mac without a password) the value shows as before it asked, where until now Linux didn’t show it at all.
- A saved value is never sent to another computer to be shown: Kuvo on each computer shows its values only in the app on that computer, and values go between your computers only as sealed vault copies. Showing a shared item from another computer’s Vault page reads this computer’s own copy; one kept only on another computer says it’s shown only there.
- Kuvo’s browser never opens Kuvo’s own private files (the vault, its running keys, the desktop app’s pairing identity, the sign-ins Kuvo keeps for agent accounts you added, its own browser profile), whoever asks and in any mode, also through a link on a page, a redirect or a shortcut (a symbolic link): a page in its place says why. What bots make in Kuvo’s folder, projects and worktrees, attachments and downloads still open.
- On Linux and a Mac without Kuvo Helper, the Vault no longer opens with a key file that has a second name somewhere (a hard link): it stays locked and unchanged, and Settings › Vault says to delete that other link.
- A Vault item kept only on another computer can be edited and deleted from here: that computer makes the change, and its value never comes here to do it. If that computer isn't answering, the Vault says so and leaves the item as it was.
- Kuvo no longer says a rented sandbox never sleeps: it rests when idle and wakes by itself when there's work.
- Kuvo installs on Linux with one command: `curl -fsSL https://kuvo.run/install.sh | sh`. It downloads Kuvo for your computer (x64 or ARM64), checks it, adds it to your apps and opens it, without sudo. Run it again to update or repair Kuvo; your sessions and settings stay. If your system lacks something Kuvo needs, it names it, with the command that adds it.
- A Linux server without a screen joins your computers with the same command and `--server`: you type the setup code in the terminal, and Kuvo goes on running after you sign out.
- Removing Kuvo on Linux, with `--uninstall` or with Remove Kuvo in the app, now takes the app away too. You choose to keep Kuvo's data or erase it; your project folders and your own coding agents are never touched.
- Kuvo installs on Windows 11 like any app: download `KuvoSetup-x64.exe` (or `KuvoSetup-arm64.exe`), run it, and Kuvo opens, with no administrator and no questions. It's in the Start menu and in Installed apps. Run the setup again to update or repair Kuvo; your sessions and settings stay, and it never goes back to an older version without asking.
- Uninstalling Kuvo on Windows, from Installed apps or with Remove Kuvo in the app, removes it whole: Kuvo stops, and the app, its Start menu entry, its links and the key it kept in Credential Manager go. You choose to keep Kuvo's data or erase it too. Your projects, coding agents and their sign-ins stay.
- Installing Kuvo again on Windows or Linux after Remove Kuvo, Keep Data goes on with the sessions and settings that were kept. Before, it set them aside and started anew.
- A coding agent that isn't installed on a computer offers only Install in Accounts, no longer Remove.
- On a computer whose OpenCode has your OpenCode Go sign-in, Go's usage ring shows as soon as Kuvo starts there, before OpenCode has first started for it.
- Kuvo no longer starts Codex when it first starts on a computer just to pick a model for Chief, so its usage history is read without Codex running. A Chief made on a new computer has no model of its own until you pick one in its settings; its conversations start on the computer's usual model.
- A side chat is now a conversation of its own beside the one you're in, with its own context: it reads that conversation whenever it needs to, as it is now, and answers you on the side while the conversation carries on. It can use its tools (fetching a page, reading files), takes pictures and files like any message, and you pick its agent and model in its own composer, the same composer as every conversation, with its messages above it and nothing drawn over them. Its tabs come back when you return to the conversation. Side questions asked with an older version aren't shown any more.
- The Welcome card lists each coding agent on a row of its own: Ready, Signed out with Sign In, or Not installed with Install, which you can do right there. Agents that are ready come first, each on its own row however many there are, and the ones to install wait behind "Install more agents". With none installed, the card asks you to pick one, and its button is "Skip for now" until one is ready. The card no longer has a "This Mac · Ready" row: a row for your computer shows only while Kuvo on it is setting up, or if it couldn't start, with Try Again.
- The Welcome card lists each coding agent on a row of its own: Ready, Signed out with Sign In, or Not installed with Install, which you can do right there. Agents that are ready come first, with more than three folded behind "N more ready", and the ones to install wait behind "Install more agents". With none installed, the card asks you to pick one, and its button is "Skip for now" until one is ready. The card no longer has a "This Mac · Ready" row: a row for your computer shows only while Kuvo on it is setting up, or if it couldn't start, with Try Again.
- A bot that's busy no longer piles up news of its sessions in its queue: the news waits there as one entry, naming each session and what it did last ("“Sign-in” finished · “Plan” asks something"), and news that comes while it waits joins it instead of adding another. A message you send a busy bot goes ahead of that news, so it reads yours first.
- Kuvo on Windows and Linux: opening Kuvo again, or a kuvo-code:// link, brings the window that's already open to the front with the link, instead of opening a second app (an installed Kuvo on Windows registers its links as it opens). The terminal works on Windows, and Kuvo on Windows reaches your other computers. The app says "This PC" on Windows and "This computer" on Linux, worded by Kuvo on that computer, never "This Mac", and shortcuts are shown and pressed with Ctrl, Alt and Shift (in a terminal the Ctrl keys are the shell's, but for Copy and Paste); code and the terminal are in a monospaced font there; Linux has the app's menu at the top left too. Files open in their default app, Show in Folder opens Explorer on Windows, and a file from another computer is marked as downloaded, as a Mac marks it. "Open code and text in" lists the editors on Windows and Linux. The Dock count shows only on a Mac.
- Signing in to a server in Settings, or to a coding agent's account, for a server or sandbox no longer tells you to open Kuvo on that computer when its sign-in page starts on that computer itself. The page it leads to opens in your browser here, and the sign-in is kept on that computer as any other is. An expired sign-in on another computer now points you to that computer's Accounts in this app.
- The Vault now shows where each integration's token is kept: an Integration Tokens card lists every integration you've signed in to, once for each computer that keeps its token, with its value hidden. Each row opens that integration in Integrations at that computer's row, marked, with what you can do there (Sign Out, Sign In Again, Try Again) and nothing ticked; there you sign in, sign out or change it.
- The Work Queue's dot on the rail is kept by Kuvo on the computer you're looking at, so opening the Work Queue there clears it for every window and client of that computer the next time each reads it, instead of in this app alone. An item's history, its Mark Done button and what an empty list says now come from Kuvo too, so a new client shows them the same way.
- For people building a client of their own: the bell's rows now come from Kuvo on your computer, each with its words, where it opens, whether it's been seen and its button, and its number and dot are Kuvo's counts. A new client lists them as given instead of picking them out of the notifications feed and wording them itself.
- Computers on a beta now update to the next beta by themselves: each checks the beta releases on GitHub (github.com/serhatandic/kuvo, the repository's new name), where before it looked only at the newest full release and never saw a newer beta.
- For people building a client of their own: which answer Return and Escape give on a permission card, and the "2 of 3" and "Question 2 of 3" words over asks, now come from Kuvo on each computer, so a new client picks no default answer itself. Nothing changes in the app.
- For people building a client of their own: what each waiting message offers (Steer, Send Now or Send, Edit, Remove), whether it shows over the composer or in the conversation, "Queue paused" with its Resume, and why an edit was refused now come from Kuvo on each computer, in its words, so a new client offers them without deciding anything itself. Nothing changes in the app.
- For people building a client of their own: a conversation's turn ends ("Stopped", "The turn didn’t finish"), the "Working…" line and the counted line over a group of steps ("Read 2 files, ran 1 command") now come from Kuvo on each computer, so a new client draws them without wording or counting anything itself. Nothing changes in the app.
- For people building a client of their own: a small test client with no rules of its own now drives Kuvo's features through the box's routes alone (conversations, the queue, Stop, permission asks, the sidebar's lists, every Settings page, accounts and usage, computers, the Work Queue, bots and the bell). What it can't yet do without deciding something itself is listed, each with the item that moves it into Kuvo on every computer, so a new Windows or Linux client has less to rebuild. See docs/testing.md, "The thin client".
- What you paste long into a group chat, such as a log or some code, now shows in a box of its own in your message, as it does in a conversation: monospaced, the first 12 lines with "Show all N lines" under them. It works with a computer that has this version; an older one shows the message folded as plain words.
- With a Work Queue mention of a number that no item has yet (like #9000), edits no longer read the whole queue a second time: only adding, importing or bringing back an item that takes a number does, and it still links the mention to that item. With 1,200 items each edit paid for that second read.
- A computer waiting on its Keychain or Kuvo Helper (while Marketplace checks, keeps or removes an app's sign-in) no longer holds up other requests: those waits are made on the vault's own thread, where before a few of them could stall everything else the computer was doing until the Keychain answered.
- A Work Queue item restored from an older backup opens again, with its files: one whose files were saved by an older version gave an error instead. Just after a restore, an item held for review is no longer shown as one that can't be kept while your main computer takes up the Work Queue again.
- A message sent while another computer is away keeps saying "Not sent yet · waiting to reach" that computer until it goes, instead of switching to "Waiting for … to confirm delivery" and back each time Kuvo tries again. A message sent while Kuvo on this computer restarts goes as soon as Kuvo is back, once, instead of on the app's own timer, up to 30 seconds later. Removing a message you just sent, before it shows in the queue, takes it out as it arrives instead of failing, and editing or removing one that's being handed to the agent is tried again as soon as Kuvo is ready, instead of on the app's own timer.
- Each computer's page in Computers shows its backups in one row: when the last one ran and where it went ("Backup · Today at 04:00 (encrypted, on studio-mini)"), with Back Up Now when today's hasn't run yet, "Backup failed · disk full" in amber with Try Again when the last try failed, or "Backups are off." After two missed days in a row, the bell tells you once. A usage card on the rail has a ↻ beside "Updated 3m ago" that reads every account's plan limits again. A computer's Details no longer says how it's reached.
- A busy computer keeps far fewer idle threads in the background (at most 64 for short file and disk work, where it once grew to hundreds), so it uses less CPU when idle. Long waits (backups, vault commands and the Keychain, deleting conversations, installing an agent's packages) no longer hold up that work, so a message you send still goes at once while they run. An agent's packages that stop downloading now give up after 15 minutes with "took too long. Try again." instead of waiting for good.
- Adding a computer to a setup with a large Work Queue no longer holds up Work Queue changes on your main computer while it sends the new computer the whole queue: they go through at once, where before they could wait more than 10 seconds with 1,200 items. The first change to a Work Queue saved by an older version no longer rewrites every item, or sends every item to your other computers again.
- Insights takes much less disk on a busy computer: usage older than 40 days is kept as quarter-hour totals instead of call by call, so a year of it takes about a sixth of the space it did (about 1.2 GB instead of 7 GB on a busy computer). Every chart, total and breakdown reads the same as before. A conversation's list of calls goes back 40 days, and says "Calls older than 40 days are kept as totals only." where older ones were.
- A rented computer (Sandbox) that's stopped while idle shows as available, never as away or asleep, and starts by itself when you open something on it: the conversation shows at once with "Waking Sandbox…", then "Taking longer than usual…", or "Couldn't wake Sandbox" with Try Again, and its files and terminals say the same. A new one is named "Sandbox", then "Sandbox 2", instead of a random host name, and can be renamed. When its plan ends it stays listed with the days left to export its data ("Deletes in 2 days" in red at the end), and its page offers Export Data: pick where to save it, follow its progress anywhere in the app, and it's checked before it says it's saved, with Reveal in Finder. A plan you were given shows "Complimentary grant" instead of Cancel and Change.
- A computer's pages stay useful when it doesn't answer: its Settings (Accounts and usage among them), its page in Computers, its row in Computers and in an integration's computers keep showing what it last said, with one quiet line instead of a blank page or "couldn't be read": "studio-mini is offline · showing data from yesterday at 21:40", "Updating from studio-mini…" while it's slow, or "Couldn't refresh from studio-mini · showing data from 21:40". Try Again sits at the line's end and says "Refreshing…", then "Tried just now" if it still doesn't answer; the line goes as soon as it does. While a computer is offline its settings can be read but not changed; one that never answered says "Can't reach studio-mini yet" with Try Again. A row that already names the computer says only "Offline · data from 21:40". A computer that can't be reached is called offline everywhere (Settings, Computers and its page), with a grey dot instead of a red one. A change made on settings that changed meanwhile on that computer is turned down, and the page shows them as they are now: "Updated from studio-mini — check and try again".
- The sidebar, Activity and the Subagents tab now agree on which subagents are at work. A subagent that only has a command left running no longer spins in the sidebar or stays listed under a closed conversation; it shows as still when you open its conversation. The dot on a bot's Activity button now shows only work of its own conversation (a command it left running, or its subagents at work), not the sessions the bot started: those still show at work on their own rows in its Activity.
- Bring your bots over from Hermes Agent, OpenClaw, OpenMausBot, OpenBot or Grok Bot: New Bot has a link at its foot, and the first run brings them over right inside the Welcome card when it finds one of those apps on the computer. The flow moves cleanly through Choose, Bringing over and Done: bots are grouped by app with their faces, what comes over (Persona, 12 memories, 4 skills, 2 schedules) and updates on by default, while bots already up to date fold into one line. Bringing over runs in the background on that computer—leaving the page or closing the app doesn't stop it, the bell lets you know once it finishes while you're elsewhere, and any failed bot can be tried again on its own. Finished rows offer Open straight to the bot's chat plus small buttons for any missing Vault API key; adding a key opens right over the page, lets exactly the bots that need it use it, and clears it across every bot that shares it (where Kuvo on that computer is older and its bots can't use keys yet, the row says it needs to update instead), and the bot's chat shows the same quiet line above its composer until done or dismissed. Other apps' past chats stay there, with what they learned kept as memories; an OpenBot transfer's chats come over as conversations. Grok Bot has no folder: copy the export skill, run it there, and drop the .zip it saves.
- Activity's Subagents row and the Subagents tab it opens count the same subagents: the row no longer says "3 working" while the tab says "Active · 0". A bot's row no longer counts the subagents of the sessions it started, a command left running is never counted as a subagent, and a subagent whose end was missed stops counting when the turn that started it ends. The same for every coding agent.
- Turning anonymous usage sharing off on a computer that can't reach your main computer now holds: that computer sends nothing from then on, and once your main computer is reachable again sharing is off on all your computers. Before, it could turn back on by itself, for example when someone kept sharing on in the first-launch note on another computer. Turning it on again later, on any computer, still works. A computer where you turned it off before it joined your setup keeps it off when it joins, and turns it off on your other computers too.
- A conversation being written to (by a client, or a slow save) no longer holds up your other conversations: a message sent, queued or stopped in any other conversation goes at once, instead of up to a second later for each one waiting. What you send to the busy conversation itself goes as soon as it's free, in the order you sent it, and Stop stops its agent at once instead of failing after a second.
- Remove Kuvo from a computer, from its page in Computers or its Advanced tab in Settings. Choose Remove Kuvo, Keep Data (it leaves your setup, stops for good and forgets the sign-ins Kuvo keeps for itself, keeping `~/.kuvo-code` for a reinstall) or Remove Kuvo & All Data (its folder and what Kuvo keeps beside it go too, with the size said first). Your project folders, your coding agents and their own sign-ins always stay, even an agent Kuvo installed. Neither choice is picked for you, uncommitted work in Kuvo's worktrees is listed before it can be deleted, a main computer hands its role over first, and it works on a Mac too. A computer that's offline is unlinked at once and never left a wipe to do later; Remove on a Mac no longer offers a wipe it can't do. A rented sandbox offers Cancel Sandbox… instead, with its export.
- Remove on a coding agent in Accounts now takes it out of Kuvo only: it leaves Accounts and the model picker, but its program stays installed (even one Kuvo installed) and a sign-in it shares with Terminal stays signed in. The confirmation says which. Accounts you added to it come back when you add it back.
- Integrations no longer stack a banner per computer over the list. Each integration's row shows a dot per computer (signed in, not yet, refused, away; hover names it) and a button that says what's missing, like "Sign In on hetzner", "Sign In on 3 More" or "Reconnect on hetzner". The button opens the integration's sheet with those computers ticked, and signing in then goes one computer at a time, saying which one, what's next, and how it ended. A Not Signed In filter beside Added lists only what's still missing somewhere, and rows signed in on every computer just say "Signed in". Integrations that use a token work the same way: you paste the token once, it's checked with the service, and only then saved, sealed, on each computer you tick, including servers and sandboxes without the app. Each of those computers checks it too, so Signed in means it works there; a token the service refuses is saved nowhere and stays in the field to fix, and a row that wasn't saved says why, with Try Again.
- A rented computer you're given (not bought) is rented from Plans like a bought one, without a checkout: Plans shows its plan on sale to you, and the rented computer joins your setup by itself.
- A computer's Work Queue no longer says "The Work Queue is still updating its copy. Try again in a moment." while it takes the main computer's items: lists, items and agents' Work Queue tools answer with the whole updated copy at once, and writes go through. A computer joining a setup with a large Work Queue gets its copy about ten times faster (1,200 items in under 2 seconds instead of about 16).
- Plans is redone to help you choose: one compact page with the headline, a strip showing your computer asleep beside an always-on sandbox of the plan you pick, the plans side by side as cards with big launch prices and what each gets you, and the recommended plan picked from the start. A bar at the bottom always says what you'd pay, with Continue to Payment; while sales are paused, Notify Me When Sales Open puts you on the list for the plan you picked. Each plan's words come from Kuvo Account, so they can change without an update.
- Kuvo now tells you once, in a small card at the window's bottom right, that it shares anonymous usage data: counts of which features are used and how well they work, and the domains of sites its browser opens, tagged only with random IDs; never your prompts, code, files, paths or names, and nothing from other tools. Learn more opens the privacy page. Keep On closes it with sharing on, and the quieter Turn Off beside it switches sharing off. The card stays out of your way and closes by itself after about two minutes of you having Kuvo in front (not while the pointer is over it), leaving sharing on; its × does the same. Nothing is sent before it's shown, on a new install and on one updated from an earlier version alike. You can change it any time in Settings › Privacy. See everything it sends in [docs/telemetry.md](docs/telemetry.md).
- In a conversation's composer, ↑ and ↓ step through the messages you sent before, like a terminal's history: ↑ from an empty composer or the first line goes back, ↓ from the last line goes forward, and past the newest (or with Esc) what you were writing comes back. Messages still on their way or waiting in the queue come first. A message brought back has its pictures, files and the agents it named with & where they still exist; sent, it goes as a new message, and what you were writing comes back after it.
- A command you stop while it runs keeps the output it showed, folded to its last lines like a finished one's, with "stopped" on its row, instead of only "Stopped." The same for every coding agent that shows a command's output as it runs (Claude Code shows it only once it's done).
- A computer with many projects, wake-ups and Work Queue items does less work in the background: a changed file is checked only against the folders it is in, wake-ups stop looking at every file again when nothing changed, the waiting count reuses what the Work Queue already read, and mail from your other computers no longer re-reads saved files each time. A computer whose Work Queue items moved to the main computer no longer counts them as waiting there too.
- A conversation on another computer opens faster: its page, whether it's working and what your messages are made of come in one answer from that computer, instead of three waits in a row.
- A message sent to an older conversation while it's being moved to the new storage, the first time it's opened, waits for the move and is kept, instead of failing after a second.
- A read of a conversation on another computer, and your answer to a bot's question, reach the agent waiting on them as soon as they come instead of at its next once-a-second look. An answer to a message sent from another computer is picked up as soon as its words are saved. A change to a conversation's notes no longer waits up to 30 seconds on a lock an older version of Kuvo left behind.
- An OpenCode command's output shows as it prints, as Codex's does, instead of only once it's done. With an older OpenCode it still shows when the command ends. Claude Code doesn't say what a command prints until it ends, so its commands still show their output then.
- Activity holds up with hundreds of sessions, side chats, commands and outputs: each section shows its first five and "Show all", which opens all of them in a list of their own; headings say what waits on you first and keep it whole; commands keep their ends; finished subagents are counted; and in a small window the card narrows so the chat stays readable.
- Work a group chat hands to a bot on another computer is from the group, by its name, as it is on the same computer: while it waits in the bot's conversation, it no longer shows the group's id as who it's from.
- Adding a computer with sign-ins copied to it saves them in that computer's own OpenCode, through OpenCode's own sign-in service, started just for the copy. It no longer stops at "Its engine isn't answering yet.": where OpenCode isn't installed, the installer says so and keeps the copied keys; install OpenCode and run the installer again with the same code to copy the sign-ins.
- A Claude Code command that printed a lot (a long build, a test run) shows the end of what it printed, where it got to, like every other agent's, instead of its first 30,000 characters.
- Insights' usage database takes about 40% less room on a busy computer: each record is kept without the details stored beside it already, and the coding agents' own calls are kept 40 days, as long as the usage history reads them. Every Insights and usage view shows the same numbers. It moves to a new file once, at a quiet time after the update is confirmed, so going back a version during an update's trial loses no usage.
- The model picker of a conversation whose coding agent isn't signed in on its computer lists none of that agent's models: where they'd be, one line says so, naming the agent and the computer, with Sign In.
- Signing out of a coding agent's own sign-in on a computer where another of its accounts stays signed in no longer leaves a full row of Sign In, Add Another Account and Update: Add Another Account moves to the signed-in account's ••• menu.
- An OpenCode session that isn't a bot's no longer sees the tools only bots have (set a job, notify you, wake-ups and watches, stop or compact sessions, make projects), as Claude Code and Codex sessions already didn't; older OpenCode sessions change at their next message. Any agent that calls one of them without being a bot's is told it can't.
- An added Codex account keeps its own databases, logs and locks instead of reaching into your own Codex's, which could stop it starting ("failed to open state DB") or damage its conversation list. It still shares your settings, instructions, skills, history and conversations, but not sign-ins: where there's no keyring, it signs in to MCP servers on its own.
- A computer with thousands of conversations keeps its conversation list current for about what one with a few hundred spends, and the app is sent only the conversations that changed instead of the whole list each time.
- Settings › Kuvo Account: sign in with a code sent by email, see the plans and their prices, marked "Not on sale yet", and ask to be told when they are. Nothing can be bought yet. Prices marked "Launch price" are kept for as long as you stay subscribed.
- A command's output shows as it prints: its step opens once it starts printing, to its last 12 lines and how many came before them, and stays open at the same height once it's done. Every command's output now folds to its last lines (searches still to their first), without colour codes, and a progress bar shows only its latest state.
- A bot or conversation hears once from each session it starts, for each thing it asks: “finished” comes when the session is done and nothing it left running (a build, a subagent) still goes, with its report, even if it ended with a short word after that. It's no longer woken with “still working”, nor again and again as the session carries on by itself after its background work ends. Questions still reach it at once.
- A message from a session's starter, or from Chief, on another of your computers is marked so, as one from the same computer is. A bot that starts a session is told it hears once for each request, not each time the session's turn ends.
- A bot or conversation hears once from each session it starts, for each thing it asks: “finished” comes when the session is done and nothing it left running (a build, a subagent) still goes, with its report, even if it ended with a short word after that. It's no longer woken with “still working”, nor again and again as the session carries on by itself after its background work ends. Questions still reach it at once. A session that sets itself a wake-up to check on something (“I'll look at CI in ten minutes”) is finished once that wake-up's turn ends, with what it found; and when you answer what it asked you (making a project, say) after it was reported finished, it’s told finished again with what came of your answer.
- Signing in to an integration on a Linux computer, or a Mac without the Kuvo app, works: it no longer fails with "The computer's safe store isn't available". The vault's key there is kept in a file only your account can read, and Settings › Vault says so.
- A coding agent can be removed from a computer, from its ••• menu in Accounts: every account of it is signed out there, the program Kuvo installed for it is removed (one you installed yourself stays, and the sheet says where), and it's listed under Add a Coding Agent until you add it back. Its conversations stay, to read; one opened offers adding it back.
- A coding agent can be removed from a computer, from its ••• menu in Accounts: every account of it is signed out there, the program Kuvo installed for it is removed (one you installed yourself stays, and the sheet says so in one short line), and it's listed under Add a Coding Agent until you add it back. Its conversations stay, to read; one opened offers adding it back.
- A message an agent sent whose delivery couldn't be confirmed says so, in a quiet line under it once it's opened.
- Mark Everything as Read reaches every computer that isn't away, including one with only group chats or whose conversations are still loading.
- Projects on a Windows computer can be removed and marked as read from another computer.
- The Projects header's ••• can only be pressed while it shows, under the pointer.
- Remove Project for a project on another computer opens at once, saying it's waiting for that computer, then fills in its words.
- With automatic status changes on, a Work Queue item moves to In progress or Needs you only while its session is on it (took it up or was started for it), not whenever a session it was handed or linked to does other work.
- A Work Queue item shows at work only while a session works on it, having taken it up or been started for it; one handed or linked to a busy session shows who it's for, without a spinner.
- A web search step reads "Searching the web" until its query is known, then names it, instead of showing empty quotes (as Codex's did).
- Adding a computer offers your OpenCode API keys to bring along again, read from the sign-ins OpenCode shares with your terminal (and GitHub Copilot's, as before). Sign-ins that renew themselves, those shared from Claude Code or Codex, and MCP sign-ins still never copy: each computer signs in to those itself.
- Once OpenCode has moved to the computer’s own installation, Kuvo removes its old private program copies, keeping the original conversations and sign-ins for recovery.
- A bot's instructions no longer repeat its group chats, which its conversation already has: they list its newest chats and the file each is kept in.

- The Work Queue no longer stops opening with "Invalid Work Queue storage" after an agent hands away the only item in its queue; a queue already caught by it opens again.
- Insights' usage database stays bounded: usage older than a year, and usage from coding agents run outside Kuvo older than 40 days (only the usage history reads it), is cleared a little at a time while the computer is quiet, and the space is given back to the disk once enough is free. Every Insights and usage view shows the same numbers; a bot unused for a year leaves the bot filter.
- Claude Code sign-in finishes without waiting for its model list, so a slow model probe no longer prevents signing out or switching accounts. Cancel waits for the native sign-in process to stop before removal.
- Stop cancels Codex's pending retries of a question's answer instead of starting another turn on its own.
- Accounts lists OpenCode like every other coding agent: each provider it's signed in to is one of its accounts, right under its row, and Sign In or Add Another Account opens the usual sign-in sheet, where you search for the provider. The separate Providers and Add a Provider lists are gone.
- OpenCode conversations keep their model lists, searchable past messages, steered replies and background subagents on newer OpenCode releases.
- A Copy button in a computer's settings (Copy Diagnostics on Advanced, a key's Copy Public Key in the Vault) says Copied, with a check, for two seconds after it copies.
- Activity shows the provider each computer reports, canceled wake-ups show their summary, and local-computer errors on Linux no longer call it a Mac.
- An agent's update in Notifications ends "Updating…" as soon as its computer says it failed, and goes back to Update once its computer is back or offers it again. A model that can't run says which computer it can't run on, in a side chat too, and its Sign In opens that computer's Accounts.

- A folder an agent shows in the side panel opens in Files right there: the folders down to it opened, it selected and scrolled into view, with its files showing, on this computer or another.
- Sent messages show their files the way the composer did: a tile each with its preview, name, kind and size, over the message, for pictures, PDFs and every other file, without the folder a file is kept in and without its name written in the words.
- A sent file that's gone says "Not found" on its tile, and one whose computer didn't answer says "Try Again", instead of doing nothing when clicked. Files in a message waiting from another computer show their kind and size like the rest.
- Bots get shorter, clearer instructions: work comes only from you, Chief, a session's starter or a group-chat split you approved, and nothing destructive, paid or outward-facing happens without your own word. Chief's setup finishes on one computer without making another bot, and Chief works from the models you actually have. Integrations are named by their place, Marketplace › Integrations.

- An agent whose process stops unexpectedly resumes its interrupted turn on its own, before taking the next waiting message. Claude Code also carries on when a background subagent or command finishes, instead of reporting the conversation finished before handling the result.
- Kuvo's own tools are now one server named "kuvo" in every coding agent, with shorter instructions and tool descriptions. Plain sessions no longer get the bot-only tools (wake-ups, watches, notifications, a job, and looking after sessions and projects), and a watch whose check prints something new on every run is paused with a note saying why. Agents may ask again for tools you had allowed before.
- New releases contain the native computer program; returning older computers still receive their signed transition release.

- Open conversations and their side panels keep their connection to the right computer when its connection changes, without needing to open the conversation again.
- Rented computers can wake when opened, wait for active work before sleeping, and catch up on updates after waking. The account retains the export window after a plan ends.
- Claude Code keeps background output while changing its settings, gives late steering replies time to arrive, and delivers answers already in progress before an update. An older Claude Code’s previous turn ending no longer ends the next prompt.
- Accounts finds, installs and updates the OpenCode you use in your terminal, including version notices and a minimum supported version. OpenCode conversations now use that installation too, with the same provider sign-ins as your terminal; existing conversations move with their history.
- OpenCode refusals name OpenCode, and ended sign-ins can be read while it is stopped.
- Signing in to an integration on all computers keeps the computers that are still there when another goes away.
- Adding a coding-agent account already signed in on this computer is refused when the agent supplies a matching account identity; the original account stays.

- Each computer checks for coding-agent updates in the background and shows available versions in Notifications without opening Accounts.
- Computers do less repeated work when conversations, usage and shared files change.
- Kuvo reaches your other computers through the relay, including coding agent updates. Try Again reconnects when the relay comes back.
- OpenCode provider sign-in waits for the providers to load, and keys added for standard providers in OpenCode’s terminal sign-in become available in Accounts and the model picker.

- A bot woken by one of its sessions’ news shows what woke it as a quiet line, and each turn it was woken for is a reply of its own instead of joining the reply before it.
- A conversation whose model can’t run on its computer says so on its model button (“opus not signed in here”), and the model picker says why above the models that can, with Sign In opening that computer’s Accounts.
- An agent’s update in Notifications always says where it stands: Updating… until it ends in Updated or in why it couldn’t, with Try Again, whichever app started it. Every row names its computer, and an updated row no longer repeats the version its title says.
- Open conversations and their side panels keep their connection to the right computer when its connection changes, without needing to open the conversation again.
- Large Work Queues no longer rewrite the whole item file to save or copy one change. Existing queues upgrade automatically after the release is confirmed.
- Custom Auto model lists are gone. Conversations that used one now use the coding agent’s default model.
- Answers to an agent’s questions and approvals are kept before they are confirmed, so a restart or an update does not ask for the same answer again. Questions from an older version also stay answered when the agent’s saved output proves it received the answer.

- When a computer no longer has a sent draft’s receipt, the warning names that computer (“This Mac no longer has this draft’s receipt…”) instead of saying “the Box”.
- The picture viewer drops its zoom buttons: pinch to zoom around the pointer, drag or swipe to move around a zoomed picture, and double-click (or ⌘0) to switch between Fit and 100%.
- Settings › Storage gives each part of the bar its own colour, in every theme.
- A Work Queue item's description opens at its start instead of scrolled to its end, and dragging a selection past the top or bottom of a text field scrolls it on.
- "Move to…" says a reason that applies to every computer (such as a command still running) once at the top, instead of under each computer.
- The Library's "Show in conversation" scrolls to the message the file came in, reading back through older messages when it's further up.
- In the Bots sidebar a bot on another computer says what it's doing, as one here does ("1 at work · lab"), an idle bot says "Last active 3h ago", and while an agent works the message field says what Send does ("Sent to the agent at its next step…").
- A computer's button that can't be used now always says why, in that computer's words, instead of "Not in this app yet".
- Command output, diffs and pasted text in a conversation scroll sideways with a trackpad swipe or Shift and the wheel, so long lines can be read to their end; a diff's line numbers stay put.
- Text in a file opened in the side panel (Markdown, code, tables, JSON) can be selected and copied as in a conversation: drag, double or triple click, ⌘A, ⌘C, or Copy and Select All from a right-click.
- A Work Queue item named in a message that's too long for its line wraps as a box on each line it's on, instead of leaving its box behind on the first line.
- A bot whose computer can't be reached keeps its face, quieter and with its eyes shut, instead of turning grey and vanishing into the background; its hollow mark beside it says it's away.
- Each computer has its own scheduled recovery check to bring back the updater if it exits, without opening the desktop app.
- An update goes through even when the running box is stuck: it's stopped after ten seconds, with your coding agents still running, and a new version that doesn't start properly goes back to the previous one by itself and says so. A stalled updater also recovers, and the updater updates itself the same careful way.

- An integration’s sheet shows each computer and where its sign-in stands, with Sign In, Try Again and Sign Out on each row and Sign In on All going through your computers one after another, skipping any that are away or need an update. A computer that comes back asks to be signed in, with Later to leave it. A link of your own is named as the server names itself, shows its host and icon, can be renamed, and is removed from this computer only or from all.
- Agents keep working even when a computer reconnects after a long stream of output: the saved replay buffer stays bounded, and a conversation shows a notice if some earlier output cannot be recovered. Older held agents are renewed when their work is done.

- Write and review skills in a full-page editor, with supporting files and a held draft. An agent can draft directly into it; only you save the skill. Names are checked on your computers, and earlier Kuvo-owned skills join the shared library when opened.
- New Skill and Edit open the skill on a page of its own, with the Marketplace’s list still beside it: describe the skill and an agent drafts it there as you watch, then ask for changes or undo the draft; or write it yourself, with Write and Preview and the skill’s files beside it.

- Agents no longer suggest in-chat widgets or Mermaid diagrams until the desktop app can display them.
- A bot on another computer reads its model, files and Files tab from that computer, even when its connection arrives after the bot’s conversation opens or changes during an update.
- Vault settings describe copying SSH public keys, checking pasted private keys and bringing over earlier saved passwords. A browser save prompt can remember never to offer saving on that site.
- Each session with a pull request shows one coloured status icon before its time in the sidebar (draft, checks running, waiting for review, changes requested, approved, checks failing, conflicts, merged, closed), and resting the pointer on a session shows a card with its folder, branch and model and the pull request as one line, in the words the computer gives it.
- The Work Queue keeps its place when the main computer restarts instead of sending another whole unchanged copy, and keeps writes waiting while that computer is busy instead of calling it away.
- Adding a web integration retries temporary connection failures and follows the server’s OAuth discovery. If it cannot connect, Add names the computer and server; if the service requires a key instead of an automatic sign-in, Add explains its Authorization header.
- A computer that is behind a signed update for half an hour can catch up even if its running box is not answering update messages.
- Each computer prepares signed updates independently and switches at the release’s scheduled time, even when another computer is behind. Computers shows when a computer cannot reach the release feed.

- Agents’ help follows the current Computers buttons for adding, handing over the main role and unlinking computers.

- The new-session view no longer has a dotted background, so Settings › Appearance has no Dotted background switch either.
- New Codex threads start again after an update that happened while a Codex turn was running: the update left Codex's held app-server unread, so every new thread, resume and limits check timed out after a minute.
- Computers shows the update's reasons in the box's own words, in the header line and on a computer that's behind, and a sandbox's plan card says when its billing changes at renewal.
- Settings › Agents has two new rows for sessions: auto-archive inactive sessions (off, or after 7, 14, 30 or 90 days) and auto-archive after the pull request is merged.
- Outputs shows how many outputs there really are (not the first page's 200), its last picture says how many more there are and opens all of them, and an older computer that can't count shows no number.
- The Activity panel no longer says "Last known activity" at its top.
- A conversation that can't take messages (such as a Codex subagent) no longer offers + , attach, mode or model pickers: its row shows only its model and level, and one line with the way to the conversation to write in.
- Work Queue status pills stay in one row that scrolls sideways, with even spacing around them; the pill that is on scrolls into view when it is chosen from elsewhere.
- The Skills page no longer has "Other Places" (Add Place): the buttons at the top add skills.
- Clicking the dimmed backdrop behind a sheet or dialog (New Skill and the others) closes it, the same as Cancel.
- Wake-ups & Watches no longer has a clock and an eye icon taking a column: headers and rows use the panel's full width.
- In a provider's usage popup, opening a second account's details no longer moves the popup away from the pointer, so it stays open and both accounts can be read at once.
- With two notices above the composer, the model and mode controls keep their width instead of shrinking away.
- Helpers that cannot take messages name the conversation to write to instead.

- Anonymous usage reports are checked against the published event list on our own server before they reach OpenPanel; invalid values and client addresses are never forwarded.
- Update All prioritizes the release already being prepared, and Computers describes why a computer is behind or catching up. Sandbox changes say which plan and billing period take effect at renewal.

- Settings › Keyboard groups the shortcuts into cards by where they work, with each key drawn as its own keycap, similar shortcuts shown together (such as “Choose model 1–9”), and search that hides groups with no match.
- Ask any agent or bot how to use Kuvo; it can look up the app’s labels, bundled help and setup without the website.
- Integrations show sign-in status on every computer, let you sign in for another computer, and remind you when an away computer returns without its sign-ins.
- A new setup comes with Chief, your main bot for coordinating work and getting started with Kuvo. When joining another setup, an unused Chief is removed; one you have talked to stays as an ordinary bot.

- Each computer can automatically archive inactive conversations or conversations whose pull request has merged, when enabled in settings.
- The vault describes which computers hold its items, who can use them, SSH key fingerprints, and the progress and skipped sign-ins when bringing passwords over from Kuvo 0.7.
- Settings › Vault keeps website sign-ins and SSH keys on their own lists, each saying who can use it, with a search that stays quick with a thousand sign-ins.
- Add an SSH key by pasting it (checked before it's added, with a plain reason when it has a passphrase) or have one made; its public key shows with Copy.
- On the Mac that had Kuvo 0.7, Settings › Vault offers to bring its saved passwords over, explains the Keychain question first, shows progress and says why any stayed behind.
- The browser panel asks "Save this password?" after you sign in by hand and offers your saved passwords on a sign-in form.
- Session pull request information includes the target branch, names of failing and running checks, and review details.
- Session pull request information includes the target branch, names of failing and running checks, review details, and one prioritized status with other active problems.

- Signing in to an integration works on computers without a vault yet, reports the actual connection status, and retires old duplicate OAuth server entries once the shared connection is ready.
- Claude usage uses the account’s own plan and current limits, including model-specific weekly limits.
- OpenCode Go shares readings for the same confirmed sign-in across computers and distinguishes saved keys from subscriptions.

- Integrations you connect work at once in conversations already running.
- A renewed subscription shows as active again without reconnecting.
- Outputs counts every listed file, including pasted pictures and pictures from agents, even in conversations with hundreds of files.
- Computers is one quiet list: each computer's name, what's at work there and whether it can be reached, with Kuvo's update said once at the top. A computer that's behind or away says so plainly, and what's at work on it opens from its page.
- Rent a sandbox or get a work licence from Plans: pick one, sign in with a code sent by email, and pay in your browser. Sandboxes show among your computers with their plan, and Settings › Account shows your plan, renewal and invoices.

- Cursor now lists the models your account can use, including Auto when Cursor offers it. Older default selections use Auto when available; otherwise Kuvo asks you to choose another model.
- Computers that miss an update announcement refresh it automatically, even when their connection already shows as healthy.
- Each Browser tab in the side panel now opens its own page, keeps it when you switch tabs, and closes only that page when you close the tab.
- The New tab field in the side panel opens a web address or web search in its own Browser tab.
- Kuvo writes far less to disk while agents work.

- Kuvo's browser names itself as regular Chrome, so sites ask you to prove you're human less often.
- Activity shows the model provider on sessions from older computers as soon as their rows appear.

- Session and bot composers keep their model, thinking level and context while their computer restarts, and read the last reported selection when its model list is not ready.
- A conversation keeps its last reported model name when its computer temporarily leaves out the model state.
- Kuvo no longer forgets access to the Work Queue and its other tools for agents running through an update.

- Work Queue sidebar counts stay visible when one of your computers runs an older version.
- Removing an integration confirms the change on the main computer. It no longer reappears as connected, and adding it again does not reuse a sign-in left on an away computer.
- Insights opens on the last known numbers even while Kuvo restarts or another computer is away, and updates them quietly.

- When you sign in by hand in Kuvo's browser, you can save your password or use a saved sign-in on its own site.

- Choose which bots or projects can use a sign-in or SSH key, ask each time, or pause its use on your computers. See its activity from every computer in one list.

- Paste or create an SSH key in your vault. Bots on Mac, Linux and WSL can use it for SSH and Git without being given the private key.

- Bots can sign in on a saved website without seeing its password. Sign-in cards also offer saved sign-ins and let you save one you type, only for its site.

- Your vault list is shared across your computers. Sign-ins and keys have encrypted copies that work offline, unless you keep an item only on one computer.

- Add vault items without keeping an unlock key in the app. Kuvo keeps the key in the computer’s safe store and opens the vault after restarting.
- Kuvo’s agent tools now tell an agent when it passes an unknown field instead of silently ignoring it.

- Work Queue items move to In review only when someone explicitly marks them ready to check. A linked conversation asking you a question moves its work to Needs you until you answer.
- Computers with long Outputs histories start faster during updates: rebuilding the saved list reads each output’s versions just once, rather than repeatedly folding its entire history.

- If an update has to go back to the previous version, Kuvo keeps the failed start’s health-check reason and startup progress for troubleshooting.
- The new-chat screen stays responsive when working through the sidebar, even in large windows and at the brightest time of day.
- OpenCode 2.4.4 updates correctly, and coding agent update notices keep one current row per agent on each computer, with the result preserved after reconnecting.
- Skills you add in Kuvo now work in every coding agent, and turning one off turns it off everywhere. Skills belonging to other tools stay in those tools.

- Kuvo uses less memory when starting and catching up on older conversations, the Library and Outputs, especially on computers with a long history.

- Codex conversations no longer start failing commands after a long day of sessions: quiet ones now let go of their files and helper processes, and the computer allows far more open files.
- Managed skills survive interruptions during an update or a move to and from Recently Deleted; a previous package stays available until its replacement is kept.

- Vault changes and the activity that records them recover together after an interrupted save, without recording the same change twice.

- A group chat recovers an answer still owed by another computer after restarting, without asking its bot twice. An interrupted Stop remains owed to the computer running the bot.

- When the main computer changes, Work Queue items and their copies recover together after an interruption, and a confirmed later change is kept until the new main has it.

- Notifications keep your coding agents' update notices after you open the bell, each with an Update button that updates it on its own computer. The rows line up, and Clear All in the bell's header clears them on every computer.
- A Work Queue item's comments can be edited in place and deleted (Delete asks first), from Edit and Delete beside each comment.
- A folded project, folded Chats, and a list's Show more or Show all row show a blue dot when an unread conversation is hidden inside; a conversation whose unread subagent isn't listed shows the dot too.
- A received reply survives an interrupted save and is not delivered again after it has been taken. Group chat Undo keeps the draft through a restart. Corrupt saved Work Queue items, model choices, account lists, personalities and side questions no longer cause other saved entries to be lost.

- Sending a message no longer cuts off a running task; if the coding agent cannot take a message while working, the selected message goes next when that task finishes.

- OpenCode messages confirmed by the coding agent are recovered after an interrupted Send Now, without repeating the message.

- Restoring an output keeps the version being replaced and its restore record; a storage error no longer reports a pin or clear as saved.
- A reply promised to another computer can be recovered after restarting Kuvo.
- Bot job edits keep the full job and its instructions together, and an interrupted deletion finishes on restart.
- Wake-ups and watches recover their schedules and pending alerts after a restart; a canceled wake-up stays canceled and a due wake-up is not queued twice.

- Queued message edits and Send Now survive interrupted saves. A message whose delivery cannot be confirmed stays available for you to send again instead of being sent twice on its own.
- Requests to use a plan reset appear in the conversation on every computer, and expire after ten minutes or when withdrawn.

- The activity card shows your conversation’s recent pictures even after it has made hundreds of other files.

- Work Queue notes can be corrected or deleted by their author or by you, with the change recorded in activity and shared across computers.
- Settings › Agents keeps your own subagents on all your computers, even when OpenCode is not running. The built-in agents and Plan mode are no longer offered.
- New Bot no longer asks where a bot’s folder goes (every bot gets its own), Cancel goes back to where you were, and the model picker’s first row reads plainly, like “Default · Claude Opus 5.5”.
- The Remove Project dialog puts the project’s folder on a line of its own, shortened in the middle with the whole path on hover, and a choice that can’t be picked looks unavailable, with its reason right under it.
- Remove Project works for a project on any of your computers, from its ••• or a right-click: the computer that holds it confirms in its own words, archives its sessions and can move its folder to the Trash. While that computer is off, the dialog says so and nothing is removed.
- Computers supplies one setup-wide update state, actual system types, the last time away computers were seen, and the conversations and bots at work there.
- Work Queue attachments are kept when an edit cannot be saved; a group chat can recover a bot's report after restarting while that bot's computer is offline. An unreadable Library index no longer causes saved image copies to be removed. Vault changes keep their item details and values together through an interrupted save. A completed Edit and Resend is not undone by an interrupted cleanup.
- Integrations show which computers are signed in, let you sign them in one at a time in one setup flow, and spot an existing integration with the same address before adding another.
- A conversation without a thinking level picked shows the level its coding agent uses, or Default when the agent does not name one.

- The model picker fills again when Kuvo confirms a coding agent’s models, without restarting the app.
- Bring your bots, memories, skills and repeating routines over from Hermes Agent, OpenClaw, OpenMausBot, OpenBot and Grok Bot, with a preview before importing and integrations turned off.

- New sign-ins to web integrations identify the app as Kuvo and provide its icon to the consent page.

- What’s New is shown once per release across your computers, rather than once on each computer.
- The Sessions rail follows unread conversations you can open, including subagents hidden under a project. Press it to open a hidden unread conversation; Mark Everything as Read says if it couldn’t finish.

- Mark Everything as Read and opening older conversations work on computers that haven’t caught up with the app’s update; if a computer refuses, Kuvo gives a plain explanation.
- Codex conversations no longer start failing commands after a long day of sessions: quiet ones now let go of their files and helper processes, and the computer allows far more open files. These improvements take effect after an update as soon as ongoing Codex work finishes, without interrupting it.
- Usage readings keep the newest valid reading when an account is signed in more than once, explain why a reading failed, and show Antigravity again wherever its usage is readable.
- Kuvo writes less to disk while agents work, without losing the usage they report.

- Add a computer with its own Kuvo work without losing its conversations, projects or bots; its Work Queue items and custom additions come along. A computer in another setup must be unlinked first, and can be added again even after doing more work.
- The model picker no longer keeps stale models after you add or remove a provider key, including when you disconnect the last provider.
- OpenCode stays stopped on computers that don’t use it, and frees its memory a few minutes after its last conversation becomes idle.
- Kuvo can recover its update signing key through an update signed with a separate offline key.

- Kuvo can update while Codex conversations from an older release are still running, without restarting their coding agent or rolling back the update.
- Agent usage follows the fresh reading on another computer instead of keeping an old weekly percentage; after a limit resets, its old percentage no longer shows as current.
- Questions answered by you or a bot leave Notifications on every computer, and the notification count matches the list.

- Coding-agent update notices stay available after you open the bell, and seeing or clearing them is shared across your computers.
- The browser in the side panel stays connected when a page takes a while to load, and reconnects automatically after a brief connection loss.
- Remove Project can archive a project’s conversations and optionally delete its source folder on any of your computers. If that computer is away, Kuvo asks you to try again when it is back.
- Conversations stopped at a usage limit carry on with their waiting messages when the plan resets, and no longer say they're limited after the reset time.

- The Work Queue supplies open counts for all labels independently of search, and supports filtering by labels and statuses together with counts for each status.
- The Work Queue is simpler to read: labels are places in the sidebar, each with its open items counted, and statuses are chips over the list that you can combine with a label (several at once, closed ones too). The page header and the row of tabs are gone, the title names the label you're in once, and a line over the list says how many items match. Deleted items are in the ⋯ menu (Show Deleted).
- The built-in browser downloads in the background on every computer, ready for the first browsing request.
- The desktop build supports ARM64 Linux tarballs alongside x64 Linux.
- The conversation's Activity lists a command only once it has run for a moment and keeps it a moment after it ends, so quick commands no longer flicker in and out. Outputs shows a row of recent pictures as wide as the card and no longer ends with notes about other computers; Wake-ups & Watches line up with their headings, a session's Stop sits inside its row, and each session shows its agent's mark from the start, without spinners.
- What's New shows no icons beside its highlights, waits until your computer has switched to a new release before showing it, and isn't shown again for a release whose highlights are the same as the last. An attachment in the composer sits as far from the box's left edge as from its top.
- The composer's row has a larger +, no spinner while the agent works (the conversation shows it), and its controls stay lined up at the end when there's no context reading.
- A conversation's notice (a computer not answering, a Stop that didn't go) is said on the composer's row after the +, instead of over the conversation's last lines.

- New Work Queue items, and changes to them from the app or an agent on any computer, are kept on your main computer, and every computer keeps a copy to list and read from, so the Work Queue still opens while the main is away. A change made while it's away shows at once, marked "Waiting for" the main, and is made there once it's back; an agent whose change it then turns down is told, and so is the bell. The queue's badge counts every item that needs you, not only the first 100. After the update, each computer's own older items, with their attachments and conversation links, go to the main once and keep their numbers (a computer that's off sends its items when it's back), so the Work Queue is one list on every computer; handing an item to a conversation on another computer, and changing an item kept on another one, work like any other change. A conversation moves between computers without its items, which stay on the main; one with items on a computer that hasn't updated yet moves once that computer has.
- Files in the side panel show Markdown as a document, pictures as pictures, CSV and TSV as tables, and JSON indented. Switch to raw source when you need it; previews refresh while open and say when a file is too large to show in full.

- A Library image whose file was deleted shows a plain tile saying "This file was deleted" instead of a broken picture, and can still be removed; an item's menu says where it came from.
- Settings › Storage shows the Library's copies of images on the Storage bar, with the most they can take.
- Signing in to an agent on another computer waits for it to finish in your browser, with Paste the Address Instead if you need it; when it can't finish on its own (another app is using its port), the field opens at once and says why.
- Marketplace checks a command even when its suggested name is taken, supplies the filtered counts and Add Integration action, and shows only the safe web address of custom links.
- Add Integration shows where a command runs even when its name is taken, and says so under the name; your own links show their web address in the list.

- Changing the main computer distinguishes a slow reply from this computer being disconnected. Unreadable legacy settings files give plain words instead of raw errors.

- Refreshing coding-agent accounts and restarting Kuvo finds coding agents you added to your login shell’s PATH.
- Cancelling a sign-in also stops it if the account was removed in the meantime.
- A coding agent's model that's no longer offered is named by its name, not its id, in the composer and on the model button.
- Use a Reset says to try again later while the maker is turning requests away, instead of offering a reset that might not go through; Always Allow shows as the computer with the account's sign-in has it.
- An agent sign-in that fails no longer reads as a computer that can't be reached, and says which agent can't take a key.
- Insights that can't be read says "Insights is unavailable on this computer." instead of an internal error.
- Waiting messages no longer vanish for a moment from the queue while the coding agents can't be read, on this computer or another.
- Resume, Send Now, Steer and Reorder say the coding agents are too busy to answer (try again) instead of saying the conversation doesn't exist.
- Changing the main computer gives a plain reason when it can't, never an internal error.
- The Move menu greys out every computer with the reason when a group chat can't be read, instead of failing; a move asked while this computer is offline says to try again once it's back online.
- A failed or waiting attempt to add a computer over SSH can be stopped or answered even when this computer can't add another.
- Settings › Storage has Show in Finder for Kuvo's folder and for worktrees kept outside it, on the Mac you're using.
- The model choices in Settings › Agents list models that came since they were last read.
- Bots are told again when a personality they have changes.
- Marketplace never restores a skill under a name another tool's skill already has, and never edits a skill that came from GitHub.
- The built-in browser checks for Chrome Stable updates automatically and switches between browsing tasks.

- Agents on a Mac can download and use the built-in browser without opening the desktop app.

- The Library keeps its own copies of images so removing the original files need not break them.
- Marketplace › Integrations lists every integration in one list: the catalog’s, links you added and commands you added on each of your computers, with their status. Filter chips under Search pick a category or only what’s added, and Add Integration takes a link or a command in one field, suggests a name and asks which computer a command runs on.
- Work queued on a computer returning from an update reaches the other computers as soon as the update is confirmed.

- Settings › Agents has a Use the Work Queue switch, to turn off sessions working from Work Queue items and keeping their status up to date.

- A message you sent with only a picture or file shows its time and Edit. Long text pasted while editing a sent message is marked as pasted, as in a new one.
- Deleting a conversation or bot also removes its coding agent’s own conversation files when Kuvo can identify them safely.

- Cursor uses its newer SDK, keeps streaming shell output, and finishes a running conversation before moving it to the new SDK.

- Updated the Outlook and Microsoft 365, Todoist, Other Calendars and Chrome DevTools integrations. Todoist keeps your existing API token.

- New setups use the link.kuvo.run relay; existing setups keep their saved relay address.

- The built-in browser updates to Chrome for Testing 158, with the latest available security fixes and refreshed Linux libraries.
- Browser sign-ins to an agent or server on another computer can finish automatically; pasting the address remains available when the browser cannot connect.
- Marketplace lists catalog integrations, added web integrations and local commands together, with an Added filter and the computer each command runs on. A link or command can be pasted to add an integration.

- When making a bot, the job you write is saved, even if you started from a suggestion, and choosing the default tone clears the suggestion's personality.
- New Bot is redesigned: the bot's face comes first, with its colours and shapes right under it, then its name and what it should help with. Model, personality and computer sit in one row, each with a default, and suggestions below fill everything in with one click.

- The menu bar shows the usage cards’ limit colours and reset times, and names the projects and bots of working and waiting conversations on your computers.
- An agent writing to a conversation on a computer that is still starting is asked to try again, instead of being told no computer knows where it is.

- The composer is simpler: its rounded box holds only what you write, with Send inside; + for files, the model and its effort, the mode, and a status spot sit on a row under it. The status spot spins while the agent works, and when it's idle shows a ring of how full the conversation is. Every attachment is the same tile with a preview (a picture, a PDF's first page, a file's first lines, a sheet's first cells) and its kind and size, and each is named in your words by its file name ("[crash.log]"), as the agent reads it. Warnings about a conversation ("isn't answering", what couldn't stop or go) are said in one place over the composer, the most important first; a warning no longer hides "isn't answering". The same composer is used in sessions, bots' conversations, group chats, subagents and the side chat.
- Updates preserve agents when Kuvo Helper renews, keep prepared computers ready, and show computers that are away as waiting. Older OpenCode conversations appear without waiting for a database migration, agent holders work in long home paths, and SSH respects configured known-hosts files.

- Editing a sent message resolves newly typed agent names, keeps pasted text and attachment types, and allows an attachment without words. A conversation on an unreachable computer no longer offers Edit, and marking a bot seen includes the answer that just finished.

- Linked Work Queue items move back to In progress on each new working turn, and to In review when the turn ends, with just one end-of-turn note per linked session. Items you have moved to In review yourself, or that are Needs you, Done or Canceled, stay put. Agents work from the queue by default; hiding the queue, turning off its setup-wide setting, or asking a conversation not to use it opts out.
- A move to a computer that is still starting waits briefly or asks you to try again, rather than saying it needs a newer Kuvo.

- New Work Queue items, and changes to them from the app or an agent on any computer, are kept on your main computer, and every computer keeps a copy to list and read from, so the Work Queue still opens while the main is away. A change made while it's away shows at once, marked "Waiting for" the main, and is made there once it's back; an agent whose change it then turns down is told, and so is the bell. The queue's badge counts every item that needs you, not only the first 100.
- A conversation's outputs show from every one of your computers again, however many there are: each computer is asked for the page you see, instead of copying its whole list to the others (a computer with tens of thousands of outputs was never shown elsewhere). A computer that doesn't answer is named ("lokum didn’t answer, so its outputs aren’t included").
- Outputs no longer fill up with what commands copied, checked out, merged or logged: more than 50 files made at once by a command, files that came with other people's commits, and logs and temporary files aren't outputs. Those already recorded are tidied away once, after the update.
- The Library says when it's still getting another computer's items ("Still getting items from mini-local…") instead of showing what has arrived as if it were all, and a search in it asks each of your computers.
- Resting on a usage ring shows a simpler card: one line per limit, with its bar, what's left and when it resets. With several accounts, each is one row named by its own name with its computers beside it, closed until you click it. A limit that's used up or on pace to run out shows in its colour, and the card's foot names up to two of them, with when it's back or when it runs out. Old readings are drawn muted.
- Two accounts of one coding agent now share one usage ring, a row each (it took three before). An account whose sign-in has expired shows Sign In in its row, which opens Accounts. A limit's reset is written short: how long within a day ("2h 10m"), its day and time within the week, else how many days ("12d").
- The update in the title bar is now an icon like its neighbours, with its words on resting there: while your computers update, only a spinner (a warning if one can't update, a check when all are done); for one computer's update, an arrow, with a dot when Update Now is offered. Once the rest are up to date and it has waited a minute for a computer that's off, the spinner turns into a still clock. Its menu lists each computer with its state, the reason only under one that needs you, with Try Again beside it, and what's new once all are done.
- A computer whose other computers talk a lot stays quieter: what's open in the app, and Kuvo's own work behind it, no longer looks again at your other computers for each message between them, only when something there changed.
- Read marks for OpenCode's older subagents are kept and sent to your other computers; the computer can also mark all unread conversations read in one project or everywhere.
- Coding agent update notices name their computer and wait until seen, even if Kuvo was closed.
- Open the Chats menu with ••• or a right-click to use Mark Everything as Read on all your computers. A project’s ••• also offers Mark Project as Read. Kuvo names any computer that didn’t answer.
- An agent's update waiting on one of your computers shows in the bell even if it came before Kuvo opened, once, named with its computer, and that computer stops keeping it once you've seen it.
- A message an agent tried to send with a mistake in it (so nothing was sent) no longer shows as a red "Not delivered" with the tool's raw text: it's one quiet line among its steps. "Not delivered" is only for a message that was sent and didn't arrive, in Kuvo's own words.
- Remove Project's confirm has Also delete the source folder, which moves the project's folder to the Trash as it's removed (on Linux, to Kuvo's trash folder); where that can't be done now (an agent still working there, say), it says why.
- Light and dark read better: faint words (times, section labels, placeholders) and links are easier to read, the accent is a calmer blue, the sidebar's search field and other fields show on every surface, the usage rings are quieter in dark and clearer in light, what waits on you is one amber everywhere, and text on highlighted rows, diffs and the terminal adjusts automatically to stay readable against its background.
- Colour themes: Settings › Appearance picks a theme for light and one for dark, from Kuvo Light and Dark, Paper, Dusk and High Contrast Light and Dark. Pointing at a theme shows the whole app in it at once, and Esc puts back yours. Follow System switches between your two as the system turns light or dark, and your choice is kept on this device.
- In the Work Queue, each status's count is of the items drawn in it, sub-items under a parent in another status counted with their parent. A sub-item stays where it is when you fold or open a status, and an open sub-item of a Done or Canceled item is listed in its own status, where it's seen.
- When the app hides the Work Queue on a computer, agents there are told to use it only when asked, including on their next turn in an existing conversation.

- Remove Project archives the sessions in its own folders, keeps the files by default, and offers a separate confirmation to move the source folder to the Trash where it can safely be removed.

- OpenCode chats can move into a project on the same computer, keeping their conversation history. Sessions whose agent keeps its original folder cannot be moved this way.

- The sidebar's Chats header, shown now even before your first chat, has a + that starts a new chat in no project, and a chat's menu has Move to Project…, which moves the whole conversation into one of that computer's projects.
- You can choose which sections show in the left rail: right-click one ("Hide Work Queue"), or use Show in Sidebar in Settings › Appearance. A hidden section still opens from its keyboard shortcut, and your choice is kept on this device.
- A project can be removed: Remove Project… in its ••• menu in the sidebar (or a right-click on it). It asks first and says what happens: the project leaves Kuvo and its sessions are archived, while its folder and files stay on disk.
- In the Work Queue, an item's sub-items sit under it even when they're in another status, and its sub-item count ("2/5") folds them and opens them again. On an item's page, Related no longer lists its sub-items again as mentions, and a long title there ends in "…" instead of running off the page.
- The rest of the icon-only marks say what they mean on hover: the dots on the rail's icons ("Bots · Waiting on you"), a bot's mark in the sidebar ("At work", "Waiting on you"), a computer's dot ("Connected", "Can’t be reached"), a group chat's new-reply dot and the colour swatches ("Violet").
- The Work Queue on one computer lists every item kept on your other computers again, Done ones included, more as you scroll, with their real counts: since the Rust box it showed only the 100 most recently closed. Agents' queue_list lists every item too, a page of 200 at a time.
- Kuvo keeps its own computer settings independently of OpenCode, so editing those settings no longer changes OpenCode’s configuration file.
- Deleting a conversation also removes its saved attachments when no conversation or move still needs them.

- A computer with thousands of conversations uses much less processor time while its agents work: a conversation changing no longer makes Kuvo go over every conversation again, and a conversation thinking no longer wakes parts of Kuvo that don't show it.
- In a bot's own chat, its answer to a session's question is a "To <session>" line whose › opens that session, and the question that stays open is exactly the one still waiting: an answered one no longer opens again when the session asks something new.
- In a conversation that leads sessions, such as a bot's own chat, its answer to a session's question is a "To <session>" line whose › opens that session, and the question that stays open is exactly the one still waiting: an answered one no longer opens again when the session asks something new.
- A refused Terminal (or anything else a computer turns down) shows that computer's own words, and no longer says the computer needs a newer Kuvo when every computer is on the same version.
- A message written while the conversation's computer was off reaches it once it's back. Before, it could be dropped as "The conversation's owner changed" when it arrived in the first moment after that computer started.
- An agent's message to a conversation on another of your computers that has just started is no longer refused as one that computer doesn't list: it arrives once that computer has read its conversations.
- A conversation on another of your computers says that computer isn't answering as soon as your list of computers does, when it's switched off while the conversation is open, and goes on by itself once it's back. Before, it could act as if that computer were still there.
- Subagents can read and change their parent conversation’s Work Queue while it is running, with the parent’s permissions and name in the history.
- Codex usage no longer gets stuck on a false 100%-left week when newer, independently supported readings show its actual week. Unidentified readings cannot make circles, and a named account stays named when another is signed in.
- Grok's usage is checked even when its last subscription ended, so a renewed X Premium+ or SuperGrok plan with nothing used gets its circle without restarting Kuvo.
- OpenCode Go with an ended subscription says Subscription ended in Accounts while its key is still entered, and its usage circle stays hidden.

- You can edit a message you sent and send it again: point at it and click Edit (the pencil). It opens in a box like the one you write in, with Cancel and Send; Esc cancels, and it sends the way your messages do (Return, or ⌘Return if you chose that). Sending stops the agent if it's working, puts files back as they were before that message, and replaces the message and everything after it with your edited words and the agent's new answer. Edit isn't shown on a message that can't go back that far. If it can't be sent, the reason shows in the box and your edited words stay.
- Try Again on a computer's failed setup, update or uninstall over SSH tries it again on that computer, and its page shows the new try as it goes, instead of doing nothing or listing it apart from the computer.
- A long message you send no longer fills the conversation. What you paste long, such as a log or some code, shows in a box of its own in your message: in a monospaced font with no line wrapping, the first 12 lines with "Show all N lines" under them, and "Show less" to fold it again. A long message with nothing pasted in it fades out after 12 lines, with "Show more". Copy still takes the whole message.
- Adding an MCP server on the web that asks you to sign in (Marketplace › Your Servers) opens its sign-in page in your browser right away, also when you add it to another of your computers (there, paste the address the last page ends on). Once you're signed in, agents can use its tools. A server whose sign-in was turned down, cancelled or never done shows Sign In on its row.
- Deleting a bot or a group chat from its page moves to the one below it in the sidebar (or above, if it was the last), or to the empty Bots page when none is left, instead of staying on a page saying the bot is gone.
- A session's question in its bot's conversation shows the question and its choices, instead of just "Asks.".
- Activity names the waiting question’s message from the first asking row, also on your other computers.
- A message to a session whose name has a dot in it names the session whole ("To Rust box 7.2c: updates…"), not cut at the dot.
- Messages an agent was unable to send have a different result from messages that failed in delivery, with the recipient and plain words instead of a raw tool error.
- The Work Queue's header says how many items there are ("48 items"), or how many of them show ("12 of 48") when a search, filter, label or status narrows the list.
- Chats in the sidebar fold under their header and show the first six with "Show all", as a project's sessions do.
- Icon-only marks and buttons say what they are on hover: the Work Queue's priority bars, status rings and assignees, the marks beside sessions in the sidebar (not sent yet, at work, waiting on you, new reply, pinned), the ••• and × buttons, and the › on a message line.
- The sidebar button is shown only on pages that have a sidebar: Insights no longer shows it.
- Back and forward sit at the right end of the sidebar's side of the top bar, as in Codex, with the sidebar button on the left.
- A hovered row on a bot's page, such as Delete Bot, fills the whole row up to the card's rounded corners, with no unhovered strips at its sides; the first and last bots in a group chat's list take the card's corners too.
- Restoring a backup no longer fails when the replacement computer has just made a record with the same name: Kuvo keeps the local record and recovers the backup copy for review.

- A message that hasn't left your computer yet says so under it, for example "Not sent yet · waiting to reach mini-local", instead of "Reaches it after this step", until it has gone.
- The bell shows each coding agent's update with that agent's logo, and an update that's out has an Update button right there: it updates the agent, shows it under way, then that it's done or why it couldn't. An agent that updated itself is listed in the bell without a notification popping up. In Settings › Notifications, "A session finishes" and "Bots and group chats" now choose between a notification or none; "In Kuvo only", if you had picked it, now reads as Never, as it showed you no notification before.
- A sheet (Add Server, a confirm, a sign-in, What's New, Quick Search…) dims the whole window and sits in its middle, also after the window is resized, maximized or made full screen. Before, the Add Server sheet in Marketplace › Your Servers left its heading, the sidebar and the title bar undimmed and sat off-centre. You can still drag the window by its title bar while a sheet is open.
- Remove from Library now works for items kept on another of your computers.
- Queue and wake-up changes reach a conversation on its new computer, even when you make the change just after moving it.
- Accounts shows when an OpenCode plan’s sign-in has ended, and Disconnect removes its saved sign-ins and keys again.
- Computers remembers where to reach your other computers over SSH, including their WSL distribution, and Try Again works for an interrupted SSH uninstall.
- The Work Queue badge updates when an item on any of your computers needs you, including when a linked conversation asks a question.
- Search all settings searches all of them: your own sections and every one of your computers, not just the computer selected. What it finds is listed by where it is (General, devbox › Agents), and picking one opens that page at that setting. A computer that can't be reached says it didn't answer.
- Adding an MCP server on the web that asks you to sign in (Marketplace › Your Servers) opens its sign-in page in your browser right away, also when you add it to another of your computers (there, paste the address the last page ends on). Once you're signed in, agents can use its tools. A server whose sign-in was turned down, cancelled or never done shows Sign In on its row.
- Signing in to an MCP server on the web no longer needs OpenCode: each of your computers signs in, keeps the sign-in and renews it itself, and every coding agent (Claude Code, Codex, Cursor, Grok, Antigravity and OpenCode) uses it without signing in on its own. Servers you were already signed in to through OpenCode stay signed in. A sign-in that runs out is renewed; one that can't be shows Sign In on the server's row.
- The bell in the window's top bar holds notices only, such as an agent update being available: replies from sessions, bots and group chats no longer appear there or count on it, though they still show as notifications as before. An agent update now shows in the bell, and as a notification, whatever "A session finishes" is set to.
- Starting a session in a new worktree no longer needs OpenCode to be running. If the session can’t start, Kuvo removes the unused checkout and its branch.
- The model picker of a conversation on another of your computers (a bot there, say) lists that computer's models as soon as it knows where the conversation runs, even if you opened it before: it no longer stays on "Finding where this conversation runs…" until you close it. When that computer isn't answering, the picker says so.
- Marketplace works for your other computers too: browsing, adding and removing apps there no longer fails with "Marketplace changes are waiting for the main computer."
- A bot on another of your computers shows its green dot as soon as it starts working, and loses it when it's done, without opening its conversation. Before, the dot could lag a step behind until you opened the bot.
- Bots in a group chat no longer talk on and on among themselves after your message: each says its piece once (the lead first), a bot asked something by another answers once, and then the chat waits for you. When what's left is your call, they say what they need from you.
- In a bot's own chat, every message to or from another session, bot or group chat is one quiet line naming who it's from or to, with its time and › to open that session, bot or chat, instead of a boxed card: group messages, the bot's answer posted to a group (shown once, no longer repeated in the next message), messages and their waited answers, sessions it starts with a task, a session's news and wake-ups. Each shows a one-line preview until you click it open; a session's question still waiting for an answer stays open until it's answered.
- Settings › Privacy no longer shows a line under Share anonymous usage saying nothing is sent until Kuvo has told you about it.
- Accounts asks again within seconds while OpenCode's providers are still being read, in Settings and on the first run, so Add a Provider fills in as soon as they're read instead of half a minute later.
- OpenCode installs and updates from its own releases in Accounts, just like the other coding agents. It no longer waits for a Kuvo update.

- Long conversations open at once, also on your other computers: the first opening after Kuvo started (as after each update) took seconds for a long bot conversation, as Kuvo read through all of it first. A conversation you opened before shows right away when you go back to it, and earlier messages come as you scroll up.
- Activity opens as a column of its own right of the conversation, with one card at its top, instead of a tab in the side panel. The conversation narrows to make room; only Activity's button closes it, and the side panel opens beside it. Its card is quieter: how many sessions work is said once, each working session shows its agent's mark turning, there are no dark count chips or blue links, and the finished sessions' filter keeps one size.
- Usage accounts have separate circles when there are just two, and their tabs use account names instead of computer names.
- Usage that hasn't been read for over half an hour is drawn in grey, in its circle and its card, instead of looking current in green.
- A question a session asks, and the end of its turn, reach its bot also when Kuvo was too busy to follow every step as it happened, and the end of a long turn of a session the bot stopped and set going again is no longer lost.
- A message to a bot or session on one of your computers goes at once while another of your computers is asleep or slow: it no longer waits behind a message for that one. Taking back or editing a message just as it goes to another computer now does what it says: before, the message could still reach the agent as first written. While that computer may already have it, Kuvo says it's waiting for that computer to answer.
- Permissions no longer mention a sandbox Kuvo doesn't have: Full Access now reads "Runs everything and never asks."
- Every Claude Code and Codex tool step reads in plain words, such as "Stopped a background command" with the command's description, instead of its tool name.
- An agent's finished thinking shows as Thought and stops spinning, and finished steps stop spinning, in earlier conversations too: they kept spinning long after the turn ended.
- Switching Codex sign-ins no longer leaves the new account's usage circles empty after a refresh.
- Refreshing usage on one computer now sends changed usage to the others, including newly seen models and accounts removed from that computer.
- The side panel's Browser and Terminal work for a conversation on another of your computers updated to the new Kuvo: the browser said "Couldn't Reach the Browser · Open this route as a WebSocket." When a computer's browser can't be shown, the panel now says so plainly, with its name, and Try Again.
- A message you send to a bot or session on another of your computers goes as soon as that computer is back after a moment out of reach, instead of seconds later, and no longer holds up your messages to your other computers meanwhile.
- A question a session asks its bot wakes the bot, also after the bot stopped that session once and set it going again: it no longer waits unseen until the bot looks.
- A computer with thousands of conversations no longer keeps two or three processor cores busy while agents work: Kuvo looks again only at what changed, instead of at everything, many times a second.
- A bot in a group chat answers as itself, from its own conversation: it knows what it agreed and promised there, answers on the model its chat shows, and the group's messages and its answers show in its own chat at once, as a card titled with the group. Before, it answered from a separate conversation that knew only its job, sometimes on an old model that no longer worked ("Model unavailable").
- A bot in a group that's busy with something else says so ("is busy · answers after its current task") and answers when it's done; Stop takes your message back before it reads it. A message you send while a bot is answering is heard on its next turn.
- Updating a computer to the new Kuvo keeps it reachable: the copy kept for going back is made while it still runs, leaves out temporary files and caches, and the computer is unreachable only while the last changes are copied. Without room on its disk, the update says how much to free and waits; if the copy fails, the computer goes on as it was.
- An update that failed on a computer is tried again by itself after a while, and Try Again always works, also after a new version didn't start there.
- Usage circles no longer show free Cursor or Grok plans, or a window that has ended without a new reading. Opening the circles refreshes stale Codex readings, including on your other computers, and a computer asked to refresh its accounts no longer stops answering after a busy moment.
- A bot whose making never finished shows as Unfinished with only Delete, and Delete removes it whole, its conversation too; before, Delete did nothing. Making a bot can't leave half of one behind any more, and a delete another computer turns down says why on the bot's page.
- Starting a session in a new worktree from a folder in one of your projects works again on a computer updated to the new Kuvo: it was turned down as giving a folder and a worktree both. Asking for Auto on a Mac or Linux computer says it isn't available in this version, not "Coming soon on Windows."
- A coding agent's reply shows word by word as it writes again, with its thinking, its tool calls and "Summarizing…" as they happen, on a computer updated to the new Kuvo: replies appeared in jumps or only once they were whole.
- A file Antigravity writes or reads after its turn has ended goes by that turn's permissions: in Ask First or Accept Edits it was written without asking. With no one to ask then, what would be asked is refused.
- When a command Claude Code left running ends after its turn, what Claude Code does next shows in the conversation, and its tools run as your settings say, instead of every one being refused with "Kuvo's settings don't allow this" until your next message.
- A switch or a menu in Settings stays as it is while its change is saved, instead of flickering.
- Settings › Model for New Sessions offers that model's thinking levels to pick, as a conversation's model picker does.
- Settings › New Sessions › Agent's menu names each agent in full with its mark, and every Settings menu shows its check at the end of the picked line.
- The Activity Card's choices are in Settings › Appearance.
- Your MCP servers are in Marketplace › Apps › Your Servers, where you add, edit, switch and remove them; Settings › Agents no longer lists them, and its server timeouts are gone.
- Each kind of notification can show in Kuvo and as a notification, in Kuvo only, or never; what shows in Kuvo is listed under the bell at the window's top right.
- Settings › Keyboard is one list you can search, with each shortcut's keys.
- Settings › Updates shows one version.
- Settings › Accounts no longer has Open Insights, nor a note about Devin.
- Settings › Permissions picks the mode new sessions start in on its first row; Full Access is offered there once you've confirmed it in a conversation.
- Settings › Agents lists only the Claude Code agents not imported yet.
- Settings › Advanced no longer lists the engine's opencode.json as your settings file.
- Settings › Accounts lists a coding agent's second account right under its first, instead of at the end.
- Bots › New Group scrolls when its bots run past the window, so the last bots and Create Group can be reached.
- A conversation on another of your computers says that computer isn't answering as soon as it stops, and stops saying so once it's back, while you have it open.
- Giving an agent an item from the vault after the item was deleted, or with the vault locked, says so, instead of "Answer reject."
- Settings › Browser › Offer Again works on a computer updated to the new Kuvo: the site stayed listed with an error.
- Adding, renaming or removing a coding agent's account, or signing out of one, shows in every window and on your other computers at once, on a computer updated to the new Kuvo: they kept the old accounts and models until they looked again.
- The model picker names a coding agent's plan again (Claude Code · Max), on a computer updated to the new Kuvo.
- Linux and Windows computers updated to the new Kuvo send their notifications again (a session finished, a question, a permission): the app had skipped them.
- A bot's work bar shows its new limits as soon as you change them, and its work updates when one of its sessions is archived, on a computer updated to the new Kuvo.
- A lead's note of its sessions' news shows as a card for each session again, and a wake-up as its card, on a computer updated to the new Kuvo: they showed as plain text.
- A coding agent's subagent says it works with the approval of the conversation that started it, as that one's, on a computer updated to the new Kuvo: it showed Ask First and let you change it to no effect.
- Signing in to a coding agent from the app works again on a computer updated to the new Kuvo: pasting Claude Code's sign-in code, adding an agent's API key, using the computer's credentials and cancelling a sign-in all failed.
- A coding agent's subagent shows the model it runs on, on a computer updated to the new Kuvo, instead of offering a model to pick that it wouldn't use.
- A computer's settings say Kuvo is running while it is, instead of "Not running" whenever no agent had needed its engine yet; on a Mac, "Let my devices connect" shows the Mac's own setting instead of saying there's no relay.
- A message you send to a conversation on one of your computers that hasn't switched to the new Kuvo yet reaches it, and the other way round, instead of waiting with Send doing nothing. One whose Kuvo is too old to take it says that computer needs the update first.
- Your other computers' bots stay in Bots while your computers restart into an update, instead of disappearing for about a minute.
- On a Mac, a session started on that Mac by name starts there after the update, and its messages say the Mac's name instead of "a machine".
- A notification already shown isn't shown again while your computers switch to a new release.
- A main computer that ran the earlier Kuvo goes on to switch your computers to an update, instead of stopping at the wait for the others.
- A queued message for a conversation on another computer leaves the queue as soon as the agent has it, instead of sometimes staying listed as queued after it was delivered.
- A conversation on another computer stops showing "Working…" and Stop when its agent's reply is done, though a command it left running goes on.
- Bots show "Waking up…" while a wake-up runs, "Hit a usage limit" or "Stopped on an error" when their last turn stopped, and that they're retrying when their model keeps failing; a conversation whose only work left is its subagent's no longer counts as working itself in Background work.
### Highlights

#### Getting around

- **One sidebar for everything**: Your bots, group chats, sessions and the Work Queue are in one list, which you can drag narrow or hide.
- **Search everywhere**: Press ⌘K, or Ctrl+K on Windows and Linux, to find any chat, session, work item or place in Kuvo.
- **Pin what you use most**: Up to nine bots and group chats stand at the top as big faces, the same on all your computers.

#### Bots and group chats

- **Calmer bot chats**: A bot writes when it has something to tell you, and the rest is one quiet line you can open.
- **Group chats that finish the job**: The bot you ask brings others in, follows the work to the end and tells you the result.

#### Your computers

- **One window for all your computers**: Sessions, bots and projects from every computer show together, each row naming its computer.
- **Updates move together**: Every computer gets ready, then all switch at once, and one that was off catches up by itself.

#### Settings

- **Permissions in one place**: Say once what agents may do, must ask about or may never do, for every session on all your computers.

### All Changes

- A conversation's Activity no longer closes when you click in the chat: the chat narrows to make room for it, and it stays open as you read, type and go to another conversation, until you close it from its button or its tab.
- Activity lists the pictures shown in a conversation (each opens in the image viewer) and a conversation's own wake-ups and watches, not only a bot's; a section with nothing in it isn't shown.
- Work Queue rows: the highlight under the pointer sits inset, as far from the row above as from the one below, and each item's number sits right by its status.
- What's New after an update shows short titled highlights in groups.
- A Windows PC counts as updated once it runs the release it was installed with, instead of showing as still to switch until the next release.
- Scrolling over the composer no longer scrolls the conversation behind it, and the conversation no longer shows through the gap under the composer.
- A picture you attach shows as an "Image 1" chip where you're writing, not as "[Image 1]" text; one Backspace removes the chip and its picture.
- Selecting words in a reply offers "Ask in side chat" and "Quote". Quote opens a small reply box under what you selected, which takes pictures too; your reply joins your message as a quote you can remove. Quotes stack, and work in group chats too.
- Pictures in a message you sent from the queue, or from another device, show as pictures, not as file names.
- The notification bell and the update chips close their card when clicked again, and the card over a selection goes away with a click outside it.

- Computers and Settings no longer say every computer needs an update, or that a computer's Kuvo is older than this app, after the update to the new Kuvo, when they're up to date.
- Kuvo no longer stops as it starts on a computer with a project kept without a name, as projects brought over from Kuvo 0.7.2 can be.
- Kuvo no longer keeps two processor cores busy all the time on a computer that has worked a while, after the update to the new Kuvo. It shares what changed with your other computers when it changes, not again and again.
- Your Library shows everything on your other computers again: a large Library now arrives whole, where another computer kept showing only the few items it had from long before.
- OpenCode sessions have Kuvo's tools (the Work Queue, sessions, wake-ups) on a computer updated to the new Kuvo: they were missing from them.
- Agents can make sub-items in the Work Queue and link items to each other (blocks, blocked by, duplicate of, related), or take a link away, as you can in the app. The item's history says which agent did it.
- Codex sessions can run commands again on a computer updated to the new Kuvo, with Codex installed by its own installer: every command had failed with "codex-code-mode-host executable is missing". When a newer agent program can't be set up whole, the one already working keeps running.
- While your computers update, one counts as updated only once it runs the new Kuvo, not while it's still on the step before it under the same version: the update no longer says "All 4 on beta.53" too soon.
- A coding agent's conversation shows its model and thinking level in the composer again, and a model or level picked in the model picker takes, on a computer updated to the new Kuvo: the chip had said just "Model" and Reasoning asked you to pick a model first.
- A message you queue while an agent works on another of your computers waits in the queue under the composer until the agent has it, instead of showing in the conversation as sent; messages show in the order the agent gets them.
- The side panel offers the browser of the computer a conversation runs on, from a window on any of your computers.
- A file an agent shows in the side panel opens there beside its conversation, whichever of your computers runs it, and a bot's side panel starts on its files rather than Changes.
- A coding agent's usage circle counts its accounts on all your computers: a second Claude Code account signed in only on another computer now joins the circle from every computer, named by the computer it's on.
- While one of your computers switches to a new Kuvo, its conversations say it's updating and, once it has updated before, about when it'll be back, instead of "isn't answering".
- Usage circles show the real numbers: Codex no longer sticks at an old week's reading (1% left when 59% was) or flips between the two, an account keeps this computer's name for it instead of another computer's "Earlier sign-in", and Cursor on its free plan or Grok without SuperGrok no longer shows a circle with all of it left.
- Coding agents can use Kuvo's tools again (the Work Queue, sessions, wake-ups) on a computer updated to the new Kuvo: every call had failed with "Kuvo on this machine didn't answer".
- On a Mac, Bots lists your other computers' bots again after the update to the new Kuvo, instead of only that Mac's own.
- Claude Code has Kuvo's tools again (the Work Queue, sessions, wake-ups, the browser) and your MCP servers, on a computer updated to the new Kuvo: they were missing from its sessions after the switch.
- Settings has one sidebar: your topics (General, Appearance, Notifications, Keyboard, Privacy, Updates, Agents), then each of your computers by name. A computer's settings open in tabs (Overview, Accounts, Agents, Permissions, Projects, Browser, Vault, Storage). What's the same on all your computers, like the time zone, says so. Pages that said "not in the app yet" are gone, and archived sessions are the sessions list's filter.
- Instructions for every session, in Settings › Agents: what you write there is given to every coding agent (Claude Code, Codex, Antigravity, Grok, Cursor and OpenCode) as a session starts, on all your computers.
- Each computer's defaults for new sessions, on its Agents tab in Settings: the coding agent they start on, how hard its model thinks, and the mode they start in.
- Stop Kuvo Here… on a Mac's Overview in Settings stops Kuvo on that Mac until Kuvo Helper starts it again at your next login, saying first what stops and what stays.
- Storage in Settings shows logs as their own part and counts coding agents' sessions under Sessions, and has Clean Up: Clean Up Old Sessions… deletes sessions not used for 30 days, 90 days or a year (never pinned sessions, bots' sessions or ones at work), and Delete Logs… empties Kuvo's logs.
- Remove Unused Worktrees… in Settings › Projects removes the worktrees with nothing uncommitted whose sessions are archived, which are now listed first.
- Advanced in a computer's Settings: Open Settings File, Show Logs, Copy Diagnostics (versions and what runs, never your names, files or sessions) and Reset to Defaults… for that computer's own choices.
- On a Mac laptop, Keep this Mac awake while agents work has Also on battery: turn it off to stay awake for agents only while it's plugged in.
- Turning anonymous usage off on a computer that isn't your main one now turns it off on all your computers, as the switch says.
- New in Settings: notifications by kind (a session finishing, a session needing you, bots and group chats: always, in the background, or never), Send with Return or ⌘Return, a Dotted background switch, Keep this Mac awake while agents work, Full Access shown as on or off with Turn Off, and the anonymous usage switch for all your computers.
- A plan's usage comes back after it resets even when it was hardly used before, instead of staying at its old reading; a "will run out" notice and the usage card always tell the same forecast; and a short pause in heavy use no longer brings the same warning again.
- Starting a coding agent's sign-in that can't begin says why, such as Antigravity's agy not being installed yet, instead of "The sign-in couldn't be started".
- A session whose folder was deleted says so ("This session's folder … no longer exists") instead of failing with an error about Kuvo's own files.
- Kuvo can be installed on a Linux desktop for your own account, opens its links from the app menu, and keeps its device key in your desktop keyring where one is available.

- Kuvo now sends a short, published list of anonymous usage events, so we can see whether agents' turns, updates and features work. It's on by default; one switch turns it off for all your computers, and `DO_NOT_TRACK=1` turns it off too. Nothing you write, no file or project names and no paths are ever sent.
- A message you send while the agent works shows in the conversation at once, as yours, with one quiet line ("Reaches it after this step") until the agent has it. The queue over the composer holds only what you queued for after the run.
- Edit changes a waiting message where it is: it keeps its place in the queue and goes once, as changed. Whatever you'd already typed comes back after Save or Esc. If the agent took the message first, Kuvo says so and keeps your change in the composer to send as a new message. Before, an edited message could lose its place and reach the agent twice.
- Signing a coding agent in or out in a terminal (`codex login`, say) shows in Kuvo within a second or so, with its models and usage, without restarting anything. A turn under way finishes first; the next one uses the new sign-in.
- Undo snapshots are about twice as fast on a Mac.
- Adding a computer over SSH works when it runs another system than this one, a Windows PC or an Intel Linux machine from a Mac, say. Kuvo gets that system's files from the same release, checks them, and keeps them for the next computer like it, so a second one adds even offline.
- When adding a Windows PC over SSH stops, Kuvo says why in the PC's own words, not a block of Windows output.
- A computer that was off when an update came catches up by itself when it's back on, instead of stopping on "can't update · operation would block" until you press Try Again.
- A computer still joining or finishing its update shows in Your Computers as a normal row with one quiet line saying why ("lokum is busy, trying again in 4 minutes") and a small Try Again; it goes by itself once the computer is in.
- A picture pasted into a conversation can be kept with a Work Queue item. A file that can't be kept is named by its file name, not its full path.
- A Work Queue item's page is laid out like an issue tracker's: its title and description are written right where they are (saved when you click away, or with ⌘↩; if someone changed the item meanwhile, it says so and keeps what you wrote), with its status, priority, assignee, labels, related items and the sessions working on it in a column beside it.
- Move between items without going back: "1 / 4" at the top of an item's page, with arrow buttons and the Up and Down keys, walks the list you opened it from.
- Items have sub-items, with how many are done, and an Activity timeline: what happened to the item (created, moved, edited, linked, worked on) with comments in between. Comment on an item, reply to a comment, and attach pictures, which show in place. Copy an item's link or its number from the buttons at the top.
- Work Queue rows no longer name a computer, and an item at work shows a small spinner instead of a second line; an item's page no longer has a card saying which computer it's on.
- An item's page shows its description as soon as it can, with a quiet placeholder while it's still being read, and an item moved on (by you or an agent) moves to its new place in the list at the same time as its page changes.
- A coding agent's turn under way, or waiting on your answer, carries on through Kuvo's later updates on every computer, Macs and Linux included.
- Computers on the last beta update all the way to the new version in the same update, with nothing to press, including one that was off and comes back.
- A Mac updating from Kuvo Code 0.7 or the first 0.8 beta brings its machines along: each becomes one of its computers, listed on both, with its conversations kept and nothing to press, including one that was off and comes back.
- Group chats in the Bots sidebar show their bots' faces instead of a plain icon: up to three, then how many more.
- A bot hears each session it started in full: the session's whole report when its turn ends, every part of a question it asks (answered part by part), and, when the session's turn ends with something still running, that it's still working. Sessions no longer report to their bot by message.
- Back returns exactly where you were: after opening a Work Queue item from a bot's conversation (also one on another of your computers), a session or a group chat, Back takes you to that conversation, scrolled as you left it, and Forward to the item again.
- Web pages Kuvo opens in your browser say they came from the app (`utm_source=kuvo`), so the site can tell. Sign-in pages, signed links and links to this computer open exactly as given.
- A conversation's Activity is one column beside the chat, opened from its toolbar button. Pin, Summary and Full are gone. **Customize** in it picks its sections (Context, Wake-ups, Outputs, Pictures, Sessions, Subagents, Side chats, Processes). Your choice follows you to all your computers, and it also appears in Settings › Conversations.
- A section you fold in the Activity card, or a sessions list you open with Show all, stays that way as sessions start and end.
- A file reached two ways (through a link to its project, for example) shows once in Outputs.
- Outputs now show what Claude Code, Codex, OpenCode and the other coding agents make in a conversation: images they make, look at or show you, and files they write.
- Help in the rail opens a short menu: What's New, the changelog, the documentation, Keyboard Shortcuts and Send Feedback, with Kuvo's version at its foot. After an update, What's New shows the release's highlights once.
- The + at Projects opens Create project: name the project and add several source folders, all on one computer you pick (this one or another of yours).
- A Work Queue item's chip in a conversation step no longer overlaps the step's own text.
- Sessions at work no longer show a time beside their spinner; the time comes back when they stop, counted from then.
- Settings comes back as you left it: the Settings button and ⌘, reopen the settings you last had open (yours or a computer's), each page keeps its scroll, each computer keeps its own page, and the place survives a restart. Sidebars keep their scroll when you switch areas.
- Reopening the app with another computer's bot open waits for that computer's bots instead of showing a different bot.
- Use a reset on a usage card asks in place in the card, and Use Reset now uses it and shows what's left.
- An agent signed in with two accounts shows one usage circle, like one with more: it follows the account closest to its limit, with the number of accounts beside it, and its card lists both.
- Pictures shown in a conversation are drawn at their own shape and as large as the conversation allows, with no box or thin line around them; several in a row share its width, and stack when they'd get too small.
- The last message in a conversation or group chat no longer hides under the message field until something else redraws the window.
- Double-clicking a step's row near the end of a conversation no longer selects text in what it opens.
- Starting a session in a folder that isn't one of your projects no longer adds that folder to Projects: the session shows in Chats, still working in that folder, and the side panel shows its files and changes. A session in a git worktree shows under the project of its repository. Projects that sessions added on their own for folders that are now gone are cleared once; their sessions move to Chats as they are. A bot can add a folder that's already there as a project, after you allow it.
- Antigravity's plan limits are no longer read or shown: its usage circle and card are gone, and Kuvo no longer asks Google for them, since Google doesn't allow other programs to use an Antigravity sign-in that way. Antigravity conversations and its history in Insights stay.

- Quieter marks: a small blue dot shows something new you haven't opened, an amber dot shows something waiting on you (and "Waiting for you" is amber too), with no counts. The open area's icon is filled in, Bots has a new icon, and the usage circles no longer carry dots.
- Marks clear the moment you open what they're about, on any of your computers: a waiting mark shows only while a question or permission truly waits, an ask answered while Kuvo was away no longer lingers, a bot's own question counts under Bots only, and a bot's own scheduled check-ins with nothing for you no longer show as new.
- Moving your sessions from Kuvo Code 0.7 brings the built-in browser's history along, as the move says it does.
- Moving your sessions from Kuvo Code 0.7 no longer fails on every try when a session's saved details are damaged: Kuvo leaves out only what it can't read, brings the rest, and names the sessions it changed or left behind.
- Moving your sessions from Kuvo Code 0.7 again, after reinstalling Kuvo, no longer stops at "Handing over your keys": keys an earlier installation left in your Keychain are reused, or kept under an "earlier" name.
- Quiet conversations release their coding agents after 15 minutes, freeing memory without interrupting background work or losing the conversation.

- Moving a group chat between computers keeps its bots’ discussion conversations and their history intact, without leaving a second recap in their memory.
- The built-in browser now works on native Windows, with its own on-demand Chrome installation and profiles.
- Conversations on another computer open with less data transferred, and an interrupted read no longer appears as a broken answer.
- Kuvo keeps computers connected when a connection check arrives a little late.

- Setting up Cursor now downloads its own small runtime on demand instead of needing OpenCode.
- Removing a worktree from Settings no longer fails because of its folder path.
- When a site asks for a passkey on a Rust computer, the browser refuses the unsupported request promptly, tells the agent to sign in another way, and marks sign-in requests for that site.
- Updating a coding agent no longer waits for your running conversations.

- Settings › Keyboard Shortcuts lists Open Folder (⌘O), Show Library (⌃7) and Show Marketplace (⌃8) by name.
- Antigravity no longer asks you to sign in again when a command it runs opens a link, or when its sign-in message shows up in a file or a command's output.

- You can choose Antigravity's thinking level (Low to Extra, where a model has them) in the model picker. A conversation keeps the level it started with.
- Removed Autopilot, reviews, handoffs, the shell in conversations and Plan mode, which could only be started with the retired typed commands. Messages that start with "/" now go to Claude Code as you typed them, like every other agent.

- A message from one of your agents reaches a busy conversation right away.

- Kuvo stays responsive while your agents run builds.

- Rust computers reuse fresh plan readings from another computer instead of asking a maker twice, keep the last successful refresh time when every read fails, and ignore corrupt saved windows instead of showing a false ring.

- Rust computers keep confirmed Claude sign-ins without repeatedly asking the Keychain, respect engine plan read holds across restarts, and show active Z.ai usage without including inactive keys.

- Rust computers keep consistent plan rings and forecasts across upgrades, group many accounts in one rail card, and show Insights bot conversations, their subagents and completed skill use without recounting older calls.

- Rust computers no longer show a signed-out account’s old plan limits as a live sign-in. Its previous usage remains in history.

- A computer that has run Kuvo on its own, with nothing made yet, can join another setup with an installer code.
- A pending wipe stays visible after the main computer restarts. You can record a lost disk or cancel a wipe that can’t erase the computer’s data layout.
- A removed computer can finish its wipe when it reconnects and retry its completion after a relay disconnect.
- A pending wipe can finish after another computer takes over as the main computer.
- A computer with a configured disk backup waits for a verified copy before it erases its work.
- Uninstalling a running member removes its desktop’s access before stopping it and keeps its saved work.
- A Linux computer or a Windows PC's WSL 2 that you add over SSH is installed as if you'd installed Kuvo there yourself, so it starts again by itself after a restart (on WSL 2, when you sign in to Windows).
- Add over SSH keeps an active change in place and lets you recover an interrupted one.
- Add over SSH copies the settings, keys and sign-ins you choose before enrolling the computer. If enrollment fails after the copy, it removes the copied keys and sign-ins.
- Uninstalling a computer added over SSH keeps its wipe pending until that computer confirms its data was erased.
- Removing a computer still revokes its access if its SSH address can’t be cleared. Retrying clears the address when the list is writable again.
- Rust computers offer ChatGPT reset credits through the engine’s saved sign-in, settle an older uncertain reset before a later one, and read native Windows Antigravity quotas from the computer’s own running profile. Codex history uses the live log’s tier before archived copies and uses the previous box’s cost arithmetic.
- A Mac still on Kuvo 0.8.0-beta.1 that has gone away can be removed from a Rust computer's list with Remove. Such a Mac sees that computer's conversations with their project, and untitled ones as New session.

- Rust computers can ask the computer holding a plan sign-in to spend a reset, share Always Allow decisions, and retry without spending twice. Antigravity can read its own running profile’s local quotas; copied billed history is counted once.

- Usage history includes Cursor account-wide events and ChatGPT subscription calls made through the engine; Claude file-owned accounts can spend reset grants, and usage warnings do not repeat when another computer takes over the same window.

- Usage history and Insights combine saved readings from your other computers, keep them when a computer is away, and group the same model under one name. Insights opens from compact indexed totals instead of re-reading each call.

- A Rust computer on its own no longer contacts the relay to renew a setup lease or number its Work Queue; adding another computer establishes the shared number reservation first.

- Rust computers keep sessions and followed Settings pages current from changes, and do less background work when no update, wake-up or peer letter is due.

- Rust computers stay quiet when nothing is working: the Work Queue, transfers, saved messages, bot edits and followed lists respond to changes instead of checking every few seconds. An unused artifact history no longer creates its files at startup.

- Rust computers share file watches instead of opening a watcher for every folder. A burst of changes from another computer no longer stops the relay connection, and a busy computer keeps accepted peer refresh and update requests until it can handle them.

- Marketplace tools now follow changes to installations, settings and the vault instead of rechecking every few seconds.

- Rust computers send changed Library and Outputs lists to one another without repeatedly sending unchanged lists.
- Rust computers run Grok and Antigravity conversations, several sharing one agent process. Neither offers a plan mode, and a conversation saved in one goes on normally. An Antigravity account signed in before Google's agy says to install agy and sign in again instead of offering an update, and a sign-in that can't start says why.

- Usage and Insights stay current while native agent databases are open, without starting the engine just to read its history or OpenCode Go account. Saved usage is repriced when its price catalog changes.

- Opening the app on a Rust computer no longer starts unused coding agents to list their accounts and models. Agent update checks are daily or on demand, and unchanged programs are not run to read their versions.

- Rust computers show Archived Sessions from other computers with the owner’s confirmation and follow their changes. Opening Settings does not start OpenCode.

- Rust computers keep Agents and Vault settings, and carry older Git preferences into their own settings.

- Rust computers serve Settings pages and keep individual changes with their own revisions. New conversations start in Ask First when no supported mode has been chosen.
- Rust computers keep usage notice settings and use accepted Claude Code and Codex turn readings for the menu rings and in-app usage warnings.
- Rust computers read Claude Code, Codex, Grok, Cursor, Antigravity and supported engine plan limits, offer Codex resets through the existing confirmation cards, and keep the portable Insights index ready by reading changed transcript projections.
- Rust computers share plan limit readings and keep one consistent ring per account. Codex rings and Insights update from watched native logs without starting an idle coding agent.

- Rust computers support editing projects and using Changes to view, stage, discard, commit, switch branches, merge worktrees and create pull requests.
- Changes and project edits accept Windows folder paths.
- On Rust computers, Mac Git commands reuse a recent login environment and the native Trash command stops waiting after 30 seconds.

- Released beta.1 Macs' machine settings commands and peer lists work with Rust computers.
- A Rust computer puts back its own files when an older Mac copies its files over them, from the signed release it runs. Released beta.1 Macs can still change its settings and personalities over SSH.

- Background commands that Codex or Claude Code leave running stay visible and stoppable through a Rust computer update. The installer also refuses release receipts it cannot read.

- The installer can finish a previously approved standalone computer wipe after a crash, then offer reinstall without touching replacement data.

- An installer leaves an interrupted installation from a newer version untouched instead of offering to start over.

- Kuvo Helper’s menu on a Rust computer shows current work, what waits on you, background work, and what your other computers last told it.

- Kuvo on a Mac tells the desktop app when it runs a newer release, and keeps the desktop’s location separate from its browser connection.

- A Mac can finish an update under its Helper, and manual engine-data copies older than thirty days are removed.

- Automatic update checks keep their six-hour schedule across restarts. Check for Updates still looks for the latest release immediately.
- Work Queue agents on Rust computers name GitHub issues by their latest title and find a live item on another computer instead of a deleted local copy.

- Work waiting for a computer’s first Rust update is sent only after that computer confirms the update.
- Rust computers hold Work Queue changes while the conversation moves, and keep saved mentions linked when their item receives a number. Local attachments selected for work kept on another computer travel with their file contents.

- Rust computers preserve Work Queue mentions when a conversation moves, return recoverable old import numbers, and retry unacknowledged queue updates promptly. Label restore previews identify an unreachable main computer.

- When one computer cannot download an update, another can send the right build even if they use different systems.

- Send Now, Steer and Resume still arrange waiting messages during an engine update, and attached files wait with them.
- Saved Work Queue attachments on Rust computers stay available while other work is being saved.

- After restoring a backup on a Rust computer, you can keep or discard held Work Queue items without recreating a deleted item or overwriting an existing attachment.

- A saved message whose conversation is no longer in the engine stays saved without holding up the computer’s next engine update.

- When a Rust computer needs a different engine for an update, current work finishes first and new messages wait. They go in order once the new release is ready or the previous one is restored.
- After restoring a backup on a Rust computer, you can keep or discard held Work Queue items without recreating a deleted item or overwriting an existing attachment.

- Rust computers reuse fresh GitHub Work Queue readings from your other computers and refuse to restore or hand over an item beside a live copy of the same issue.

- A computer removed from your setup can be added back after it restarts; it no longer says it has setup data that needs a merge.
- Work Queue history on Rust computers no longer records an edit just because an old item lacked empty fields, and an interrupted local handoff is cleaned up on the next write.
- Assigning personal Work Queue items to a local bot moves them into its queue on Rust computers.
- Moving a conversation to another computer carries its Work Queue, its attachments and saved decisions; a changed attachment keeps the move from switching.
- Work Queue totals on Rust computers include older Done and Canceled items kept on other Rust computers, even when only recent items are listed.
- The Rust box checks Claude Code sign-in and lists the models available to each account.
- Allowing a coding agent's command works again after a while with only coding agents at work: it no longer fails with "Kuvo couldn't verify this computer's current permissions", and Full Access no longer asks about every command then.
- When Claude Code stops before answering, the error shows its last complete line, including words it wrote just after it stopped, and never part of a line it was still writing.

- On Rust computers, a coding agent's turn goes on through an update: an approval it was waiting for shows again once, approvals you gave for the turn still apply, and messages waiting behind it go once, in order.
- Stop still works while a conversation waits for its current turn to finish before moving.
- Rust computers answer conversation reads from your other computers.
- A move carries forwarding decisions saved while the conversation is on its way.
- Messages can still reach another computer after the sending tool stops waiting for a reply.
- A conversation with a background command or subagent running stays on its computer until the work finishes.
- Kuvo retries deleting an expired backup when the first attempt fails.
- Before moving a conversation, Kuvo says if its delegated sessions or unanswered questions will stay on the current computer.
- Messages still reach a conversation after it moves back to its first computer, even while that computer is refreshing its session list.
- A computer can retry a conversation move when its own unfinished copy is still on the destination.
- A conversation’s follow-up notes reach its latest computer after the sender restarts or the move announcement expires.
- An older conversation can still hear from the conversation that started it, even after it leaves the list of recent conversations.
- After a restart, Kuvo still asks the destination to remove an unfinished copy of a failed move.
- An older move that already started switching on a managed setup stays held until the destination confirms ownership.
- A paused queue keeps its message order after a move and shows the original words alongside its attachment names.
- A conversation stays on its current computer and resumes its wake-ups if preparing the move takes too long.
- A moved conversation can send and receive replies by name while its old computer is still cleaning up the original.
- Your other computer learns a newly created conversation’s name before its message arrives.
- Notes for a moving conversation wait for its new computer to confirm the move, then reach it while the original is being cleaned up.
- A conversation stays on its current computer while Kuvo indexes the receipts required for its move.
- Undo and worktree snapshots no longer run a project's own git filters or hooks while saving its files.
- The Rust box can reopen Work Queue items and attachments, recover an interrupted status migration, and use the main computer’s signed labels and number grants.
- Undo and worktree snapshots no longer run a project's own git filters or hooks while saving its files.
- Deleting a conversation while its agent is stopping no longer causes a transcript write error.
- Undo waits for file recovery when it is the first action after a restart.

- Coding agents receive readable tool replies when an older desktop connection returns an unexpected reply format.

- A project marked removed by hand in its settings file is listed the same way it's treated.
- Windows uninstall completes when there is no sign-in task to remove.

- Windows installer codes can enroll a computer before enabling sign-in startup.
- The Mac installer can set up a new computer directly from the signed Rust release and start Kuvo Helper.
- The Mac installer explains why it leaves a machine installation and an earlier app’s sessions in place.
- The Mac installer recognizes the selected home even when its name is written with different capitalization.
- The Mac installer reports that it is waiting when another move is already running.
- When the Mac installer resumes an interrupted setup, it says where it saved the earlier files.
- When an earlier Mac app still has sessions, the installer explains why it offers a move.
- The Mac installer explains when it keeps an existing machine setup in place.
- The Mac installer explains when there is nothing to move or an earlier move needs to finish first.
- The Mac installer reports an unreadable move journal before preparing a release.
- The Mac installer offers to start Kuvo Helper when its launchd job is loaded but stopped.
- A returning computer taking the TypeScript bridge stays out of Runs on, conversation moves and cross-computer messages until the keeper confirms Rust.
- On Linux, a route socket from the earlier program no longer blocks the backup before switching to Rust.
- The Linux installer can set up a computer from a signed Rust release and retry a failed first start while keeping earlier work.
- After a successful Linux install, earlier unfinished installer staging no longer makes the computer look uninstalled.
- A Linux installation stays complete if its old staging files cannot be deleted.
- Uninstall on a stopped Mac removes Kuvo Helper’s login job and retains your saved work.
- Uninstall removes Kuvo’s reboot entry from a stopped computer’s crontab and preserves the other jobs.

- The Rust box can open existing encrypted vaults, and a Mac move carries sign-ins for custom Claude Code accounts.

- Kuvo on native Windows keeps running after the SSH connection closes and starts again when you sign in. Only your Windows account can access its installation folder.
- A computer verifies the signed pack for its platform before preparing a Rust update.
- The main computer waits for reachable computers to prepare a Rust update before switching. A computer that was offline can catch up when it returns.
- A returning computer can get a signed update from another computer when the release feed no longer serves it. On a Mac, Kuvo restarts an older Helper when the update is ready.
- A computer keeps a manual update check until its main computer can receive it, even if the computer restarts first.
- A failed release or engine download can be retried for the same signed release after the computer restarts.
- A reachable computer can retry a failed fleet download when another computer in its setup asks.
- The computers list reports failed release downloads across the setup and whether they can be retried.
- The computers list shows when each computer is preparing, ready, switching, up to date, or out of reach during a signed release update.
- The computers list shows the setup’s release progress and keeps the completion visible for ten minutes.
- A computer reports how much of a release it has received from its peers.
- The computers list keeps showing a signed release switch during the computer’s restart.
- A computer reports when it must wait for the next release after it receives an unusable update.
- If a release fails to start and Kuvo switches back, the computer shows why it is waiting for the next release.
- Kuvo clears superseded release files after preparing an update and keeps the files still used by running work.
- The computers list shows when it last heard from an unreachable computer even if that computer sent no update status.
- The installer reports damaged release media, a local engine archive path, or a failed engine download during its status check, before it writes to the computer’s home.
- A computer keeps checking the signed release feed if a saved update has an untrusted signature.
- Kuvo keeps the signed release carried by its app for the fleet update, even after the app goes away or the computer restarts.
- Update status reports the step actually under way and remembers how the last check or release switch went, including after a restart.
- A Rust main computer can send its signed update to a returning Kuvo Code 0.7.2 machine over its saved SSH address, including when its earlier engine and link are still running.

- An acknowledgement for the wrong part no longer advances a move before that part arrives.
- A moved conversation opens on its new computer while the original is still being cleaned up.
- A computer can restart while a message tool waits and still give it the reply.
- A conversation that moves again opens and receives messages on its latest computer.
- A computer goes back to its previous Rust release if the new one fails to start. Work written during the attempt stays.
- Searching files for a web address with a “?” in it, or in a folder whose name has one, finds what you typed.
- A computer can rejoin after unlinking even when its Usage settings were refreshed for the standalone setup.
- A computer with a retained session database can rejoin after unlinking when its saved work hasn't changed. A Rust computer clears its machine sign-ins and keys before completing unlink.
- The Rust box can verify encrypted backups on disk, over SSH, or on another computer through the relay. Restore keeps recovered pending work paused for review.

- Older computers can update after goals and slash commands were retired. An interrupted trial preserves the existing setup.
- A delayed update from another computer no longer brings back work it already cleared.
- A bot’s work list on another computer updates when you archive one of its sessions.
- Letters and conversation reads reach the computer that owns the session, even when it has no SSH name.
- Adding a Mac over SSH starts the engine in time to verify the installation and copy sign-ins.
- The main Mac assigns Work Queue numbers after startup using its saved relay lease.
- One-shot SSH requests can report whether coding agents need a restart to enter the sandbox.
- Removing Kuvo reports when other computers have yet to receive the desktop’s revocation.
- A Mac’s backup keeps the computer identity needed to restore it onto a replacement.
- The coding agents stay reachable during a bridge restart, and Try Again waits for the bridge to come back.
- The Mac migration command now carries sessions, attachments, settings, and keys from older Kuvo installations.
- The Mac move carries older bots and group chats, retries when the source changes, and identifies an app that still has a file open for writing.
- The Mac move can recover an interrupted file placement and keeps files from a removed installation together for later recovery.
- An interrupted new Mac installation can be run again. Files from the previous attempt stay available in the trash.
- A long pending message remains readable after a Mac move when an emoji falls at the size limit.
- An older machine can carry its saved settings, letters and browser pages into the Rust box when it first starts.
- The Rust box can use an installer code to add a new computer to its setup and share computer name changes over the relay. Its main computer can revoke another computer’s access and keep the unlink receipt.
- A Rust computer can add a fresh account over SSH when it has the compatible release to copy.
- Adding over SSH explains changed host keys and refused sign-ins, and preserves an unreadable saved list of computers.
- Add over SSH asks you to confirm a changed key you previously trusted in Kuvo. An old answer cannot replace a newer saved key.
- Adding a second SSH address for a known Mac preserves older Kuvo work stored beside its current installation.
- Adding a Mac over SSH tells you when its older Kuvo data needs an update and leaves that data in place.
- Adding over SSH explains how to clear a reservation left by an older Kuvo after restarting the other computer.
- An SSH Add stops before copying Kuvo if the desktop that started it loses access during the check.
- Adding a computer over SSH accepts the engine when its verified download runs successfully.
- If a computer cannot join over SSH, Add reports the last enrollment diagnostic from that computer.
- A removed computer can clear its wipe receipt after the main computer receives its first completion message.
- An installer code can carry the sign-ins and keys you select from a Rust computer. Retry the same code if the new computer’s engine could not save them.
- If work appears on a computer after it starts joining, the installer keeps that work and cancels its unfinished enrollment.
- Uninstall on a stopped, standalone Rust computer can clear its desktop identity and local credentials while retaining its saved work.
- Uninstall tells a running main computer with members to hand over its role before it can be removed.
- If uninstall cannot remove the desktop identity, it reports that failure first and can be retried after the folder permissions are repaired.
- Wiping the last standalone Rust computer stops its Unix resident and erases its installation when it has no keeper or configured backup.
- The installer resumes an authorized wipe and offers reinstall after erasing the previous installation.

- The Rust box offers the same time zones as the TypeScript box and keeps older clock settings until you choose a time zone.
- The Rust server moves OpenCode chats with their wake-ups, waiting messages and attached files, and keeps letters going to the computer that owns the chat.

- The Rust server keeps local OpenCode queues and can settle a retried send after a restart.
- The Rust server retains local drafts and their receipts, reads OpenCode questions and permissions, and searches local conversations.
- The Rust server lets you take back, steer, or send a draft waiting on this computer. It keeps the draft you take back until the composer restores it.
- Retrying a desktop message after a server restart confirms a message already received, without sending another copy.
- On the Rust box, a draft can wait for its conversation’s computer, starred models appear across the setup, and conversation search includes other computers.
- Windows project keys open their session lists, and branches keep attachments they refer to by Windows paths.
- Summarizing a conversation you’ve already read keeps it marked as read.
- The Rust box shows the coding-agent status reported by each computer and leaves conversations waiting for you out of its working count.

- The Rust box pairs your desktop app across your computers and learns about removed devices when it reconnects, even while your main computer is away.

- The Rust box keeps shared preferences and their saved decisions when another computer becomes the main computer.
- Kuvo keeps the previous file intact if Windows has it locked and refuses an unsupported home layout before starting.

- The Rust box can show your other computers’ saved sessions and notices as soon as it starts, with their last-seen time when they’re away.
- The Rust server starts OpenCode when work needs it, keeps it running through a server restart, and parks it when idle.

- The Rust server keeps live updates through a brief disconnect and queues SSH calls while Kuvo starts.

- A conversation on another computer that's restarting, updating or off now shows its last messages, readable and scrollable, with one quiet line under it ("mini-local isn't answering · seen 5m", or "is updating"), instead of an empty page saying "It may be asleep or offline." or "Kuvo is restarting." You can still write: messages wait and go once it's back, and the conversation catches up by itself.
- While a computer switches to a new Kuvo release, its bots and sessions keep their usual look, saying "Updating…", instead of turning grey. A computer that's quiet for under a minute is shown as live; "seen …" is only for one that's really off.
- Local builds and tests generate the box bundles and route vectors from the checkout.

- Notifications and the Dock count include work from across your setup.
- Activity Outputs includes files made by sessions delegated to your other computers.
- Settings lists archived sessions across your setup and confirms deletion on the computer that owns them.
- Searching inside conversations includes every computer that can answer when you search.

- System notifications and the Dock count come from the setup’s nearest box.
- Bots no longer offer goal cards or keep working toward goals from old cards.

- Old engine command messages show the text the engine received.

- Activity shows finished bot sessions and opens command output even if the command finishes as you open it. Claude Code keeps its final command output, and Codex background terminals appear under Processes.
- Add a Windows PC running Ubuntu on WSL 2 as one of your computers. Kuvo starts at Windows sign-in and shows edits to projects on Windows drives in Changes.
- **+** next to Projects in the Sessions sidebar, and **File › Open Folder…** (⌘O), pick a folder on this Mac and add it as a project.
- The filter button beside the sidebar's search is gone; archived sessions are in **Settings › Archived Sessions**.
- A pinned Activity card stays pinned as you switch conversations and after a restart.
- The pinned Activity card shows only what's live (context, sessions, subagents and processes running), with **Summary** and **Full** to switch between that and everything. Rows open inside the card, so the conversation no longer jumps, and **Unpin** just closes it.

- The Work Queue’s Deleted list includes items kept on your other computers.

- The Library opens with files from your other computers, including when you switch to a tab or bot you haven’t browsed before.
- The workspace badges count items waiting on you across your computers.
- Insights waits for a reachable computer’s first usage copy before showing a total for the setup.
- Conversation links open sessions on the computer they run on, with their live replies, queue and asks.
- Editing or deleting a bot that’s gone tells you the bot is no longer there.

- **+2** under the usage rings, where the rail hasn't room for them all, shows the other rings beside it, each opening its card as the rail's do, instead of pointing to Insights.
- In Marketplace, the picked category ("All") shows its whole edge, no longer cut at its sides.
- A Work Queue item's chip written in parentheses, like "(#975)", no longer shows the parentheses around it.
- The new-session background stays inside the main view instead of showing a strip of dots over the sidebar's edge.
- With a bot on another of your computers open, the title bar names the bot instead of saying "Bots".
- Weekly and monthly usage cards keep enough readings to say whether a limit will last until it resets, even when usage is read frequently or the box restarts.

- The Sessions sidebar picks up your other computers' sessions when the box reconnects after starting or updating.
- Sessions from your other computers show under their projects, with **Show more** and the project total. Their last lists stay available if this computer's session list is still loading.
- The mode picker shows Auto as coming soon for native Windows and WSL2 boxes. New conversations there start in Ask First by default.

- Reopening the app goes back to the bot's conversation you left, on this computer or another, instead of the bot's settings page when its computer took a moment to answer. A conversation you'd scrolled up in opens where you were reading, and the side panel opens again if you'd left it open.
- The main view's rounded corner beside the rail has one clean edge again, instead of a faint square corner showing past it.
- Every skill in Marketplace has Remove. Folder skills go to Recently Deleted on each computer, and removed built-ins can be added again from the Kuvo catalog.

- The update in the title bar only moves forward: each computer is grey while it gets ready (with how far, where Kuvo knows), blue once it's ready and while it switches, and green only once it's up to date. Its title says where the update is, a computer that's off says when it was last seen, and it stays for ten minutes after your computers finish, saying so.
- A conversation's Activity shows its context bar from 0, and you can pick where conversations are summarized right under it: 200k, 400k, 600k or Never, the same setting as Settings › Conversations on that computer.
- Signing in to a coding agent is one short sheet for every agent: where its sign-in ends on a code to paste back, the field is there at once, ready to paste into; where it finishes by itself, it just waits. Open the Page Again is there if the page didn't open, and × closes it.
- One model picker everywhere: the composer, side chat, New Bot and a bot's settings, Marketplace › Add Agent and Settings › Models. Your favourites (★) and each provider sit down the left, the provider's models in the middle with "Search models…" across every provider, ⌘1…⌘9, ☆ to add one to your favourites and "Show more", and the model's reasoning levels on the right.
- The composer has one chip for the model and its effort ("Opus 5.5 High"). Permissions moved into the picker, along its bottom: Ask First, Accept Edits, Auto or Full Access, each with a line on what it does. In a tight window the chip shortens instead of pushing Send out of the composer.
- Codex models with a fast mode show Standard | Fast at the bottom of the picker. The choice is kept on that computer for that Codex account, as Codex's own `/fast` does.
- Your favourite models are the same on every computer in your setup.
- Marketplace › Add Agent picks its model in the same picker, instead of a long list.

- Opening or closing live lists such as Bots no longer holds up other requests when filesystem watches are slow.
- Runs on lists this computer's models at once after Kuvo restarts, as they last were, instead of waiting for them to be read again.
- The Library shows your other computers' items at once, and keeps showing them while a computer is away or not answering, as they were when it was last seen.
- A long command an agent runs and waits on now shows in a conversation's Processes (formerly Background processes) while it runs, not only inline: click it to see what it's printing, and Stop it there. For Codex, Claude Code, Cursor, Grok and Antigravity, Stop on such a command stops the agent's turn, as it does in their own apps.
- The Marketplace is in the desktop app, on the rail (⌃8): connect apps with their own logos and add your own MCP servers, add ready-made agents as bots on any of your computers (their routines start off until you turn them on), and browse, preview and install skills, from a GitHub link or a folder too. It's free, and what you add is there on all your computers.
- Settings › Integrations and Settings › Skills are gone: everything they did is in the Marketplace, including turning a skill off on one computer, Recently Deleted and Other Places.
- New Bot no longer has templates to start from; it points to Marketplace › Agents instead.
- The desktop app shows all your computers in one window, and the computer picker is gone. Another computer's sessions are listed under their project and open on that computer; a project is named for its computer only where two share a name.
- While a computer is away its rows stay, saying when it was last seen, or "Updating…" while it switches to a new release. Once it's back they're live again within seconds, its bots included, instead of saying "Can't be reached".
- The Work Queue lists every computer's items together, and its filter no longer offers a computer. Before its first answer, the Work Queue and Insights show one quiet loading line, with their tabs, search, filters, periods and refresh coming in with the data.
- A new session has Runs on beside its model: pick which of your computers it works on, and its models, modes and projects are that computer's. A computer that's away is listed with when it was last seen, and can't be picked. New Bot has the same choice.
- Each computer's settings are on its page under Computers, with a Settings row there; Settings itself holds your own. Its row at the foot still takes you to this computer's.
- When this computer's Kuvo needs updating, each area shows its title and one line saying so, with Update Now beside it, instead of a page in the middle. A computer that can't be reached keeps showing what it last had.
- Your sessions and group chats show as soon as Kuvo starts, as they were last, while it reads them again; they're empty only the very first time.
- Send is never greyed out and never spins: send as many messages as you like, while one is still going or while the computer is away. Each goes once, in order. If the computer isn't answering, one quiet line says so and your messages go by themselves once it's back; there's no Retry to press, and each waiting message can still be edited or removed.
- Messages waiting for another computer keep going after you quit the desktop app.
- Send is never greyed out and never spins: keep sending messages while one is still going or while the computer is away. Each goes once, in order. If the computer isn't answering, one quiet line says so and your messages go by themselves once it's back; there's no Retry to press, and each waiting message can still be edited or removed.

- Insights reuses its local history index after a restart and skips unchanged conversation files when refreshing. Large histories are counted in the background in smaller batches.
- While the agent runs a command or thinks, its steps line is the only spinner: "Working…" shows only between steps.
- Pictures in conversations, the composer, the panel, Activity and the Library have one clean rounded edge, with no corners showing past it.
- A project's longer session list says how many it has: "Show 10 more of 44", then "Show all 44" for the last of them. Activity's sessions fold the same way ("Show all 9").
- Pointing at a Work Queue chip in a reply shows the pointing hand, not the text cursor.
- Pointing at a Work Queue chip in a conversation opens one card, beside that chip, and it stays open: it no longer blinks, or opens under every chip for the same item.
- The composer floats over the conversation: messages scroll under it instead of stopping at its top edge, and the last one always scrolls clear of it, in sessions, bots, group chats and the side chat.
- Insights reuses its local history index after a restart and skips unchanged conversation files when refreshing.
- Requests stay responsive while Kuvo reads saved artifacts and fills the Library at startup.

- Editing a message waiting in the queue brings back all its files, pictures included, even ones sent to another computer, so you can keep, remove or add files before sending it again.
- Side questions can include pictures. They're answered by the model you pick or the conversation's own, if it can see pictures. Side questions in a coding agent's conversation still take text files only.
- Opening the Browser tab starts the computer’s browser when it’s stopped, including after a Kuvo update.
- The context bar keeps the model's window after a restart, including when the next reply only reports tokens used.
- Sessions in Git worktrees appear under their original project, including worktrees created outside Kuvo.
- Older conversations keep their place in the sidebar when Kuvo rewrites their history or changes session settings.

- The box checks conversation permissions faster after a restart and uses fewer resources to track message delivery.
- Kuvo boxes can browse the free Marketplace offline, share app and skill installs across a setup, and create a bot from an agent with its routine paused.

- The side chat's composer has the paperclip and the model and effort chips: attach text files to a side question, and ask it on another model than the conversation's, which stays on its own. Pictures can't go with a side question yet; it says so.
- Large coding-agent conversations use much less memory when Kuvo starts, saves a reply, or counts usage in Insights. Pictures from those conversations are kept with their session and can still be opened.

- Changing an agent’s settings leaves its running background work alone. Older Claude Code and Codex sessions keep their process when their summary setting matches the default.
- Running Codex and Antigravity turns keep going when a Kuvo update replaces their bridge.
- Resting on a usage ring now says how fast each limit is going: "5-hour · 38% left · runs out ~17:45, resets 18:35" when it's on pace to run out before it resets, or "lasts until reset", from your recent use (nothing is guessed until there's enough). A small amber dot on the ring marks an account on pace to run out, red one that's used up ("Back at 20:00"). Each card shows only its own account, 5-hour first, then Weekly. An agent with three or more accounts is one ring with their count; its card shows them all, emptiest first, and the one in use in full. Codex's card shows its resets ("2 resets left · next expires Nov 30") with Use a reset, which asks first and uses the one that expires soonest.
- A usage ring's card is never empty: when a coding agent's limits can't be read for a while (Antigravity's, on a computer where it isn't running), it keeps the last numbers and says "as of" when. An account whose limits were never read has no ring until they are.
- Show in conversation in the Library opens a bot's conversation in Bots with that bot selected, instead of in Sessions. Notifications, search and Activity open a bot's conversation there too.
- The sidebar stays hidden once you hide it: switching between Bots, Sessions, the Work Queue and the rest no longer brings it back, and it stays hidden after a restart.
- Conversations using OpenCode models keep running during box updates. When an update needs to replace the engine or the bridge following a turn, it gives that turn time to finish and tries again later if it’s still running.
- Stop cancels startup before Claude Code, Grok, Antigravity or Cursor can start on a message you canceled. Cursor also closes an agent that finishes starting after Stop.
- Queued work and goals can use the reset time reported by Claude Code, Codex, Cursor or the engine after a usage limit.
- Codex subagent rows show the model Codex resolved for the child. Antigravity and Cursor show a requested model with a label.
- The Library leaves out files from coding agents’ project skill folders.
- A conversation's Activity shows how full its context is (for example "412k of 1M"), with a mark where it will be summarized and a note when it's close. Pin Activity to keep it as a small card at the top right of the conversation while you chat, with a line each for its sessions, outputs and processes; many sessions fold to one line.

- A Work Queue item named in a reply shows as a small chip right where it's written (its status, number and title), and a Work Queue step shows its item's chip in its own line. Clicking a chip opens the item in the Work Queue.
- Time, Copy and Quote now show once per reply, at its end, and Copy takes the whole reply.
- Replies no longer end with a "Worked for …" line.
- Insights has a refresh button beside 7d, 30d and 90d that counts your usage again, and says when its numbers were last counted ("Updated 5m ago").
- A conversation on another computer no longer freezes on an old "Working…" step: its steps, replies, asks and queue keep arriving as they happen, through a restart of that computer or a slow connection, and what you missed while the connection was down fills in once it's back. A computer shows as offline only after it has been silent for 30 seconds, not when one answer is slow, and what it asks you stays on screen while it restarts.
- A message waiting over the composer always has its actions, even while it's still on its way: Remove and Edit take it out as soon as it arrives, or say it was already sent.
- Sending a message is seamless: what you send shows at once where it goes (the conversation for Send, the queue over the composer for Queue for After This Run) and stays there until the agent has it, never disappearing or jumping between the two, with no "Sending…" wait. A message you steer into a run leaves the queue at once. If your computer restarts or the connection drops while sending, Kuvo checks with it and finishes the send by itself, instead of saying its outcome is unknown.
- Messages waiting in a conversation's queue are no longer lost or paused when Kuvo's coding agents restart (an update, a restart): they go once, in order, when the agent is back.
- Kuvo uses less memory while idle. The session engine starts when needed, and the engine and the machine’s browser close after ten minutes without work.

- Warnings and errors look the same everywhere: one quiet row with a small colored icon, what happened, why, and at most one action, placed where it applies. A message that couldn’t be sent says so under it with Retry, a sign-in that ended says so inside its account row, a turn that stopped says why under it, and a computer that can’t be reached says so beside its name. Moves that failed or finished now wait under the bell in the title bar instead of a card over the window. Each notice goes away by itself once it’s resolved.
- Antigravity now runs on Google's Antigravity CLI (`agy`), installed with Google's installer and kept up to date with it, so it gets Google's newest models and fixes. Sign in with your Google account and paste the code Google's page gives you; this works from your phone or another computer too. Its Claude and GPT models show as "Claude Opus 5.5 (Antigravity)" and so on, apart from Claude Code's and Codex's own. An account you signed in to before keeps working, and asks you to sign in again to update it.
- Claude Code, Codex and Grok no longer update themselves while Kuvo runs them, unless you turn on Settings › Computer › "Update coding agents automatically". With it off, your computer tells you as soon as a newer version is out ("Codex 0.161.0 is available"), with Update where Kuvo can update it; with it on, it tells you once an agent updated itself. Each version is mentioned once.
- What you send appears immediately in the conversation or queue and stays visible until the box has it. If the connection drops or the box restarts, Kuvo retries the same send. Steered messages leave the queue as soon as you steer them.
- Long Claude Code, Codex and Grok conversations summarize earlier by default, so ongoing chats and bots spend fewer tokens replaying old context.

- A new conversation opens on a calm dotted sky that follows the time of day on your Mac: dawn, day, dusk and night, changing gently over the hours, in light and dark.
- Codex and Grok plan usage is now read by asking Codex and Grok themselves, so it keeps showing after their sign-in renews. Removing an added Codex or Grok account also signs it out.
- On Linux computers, Claude Code, Codex and Grok now use their own sign-in, the one you use in Terminal there (`~/.claude`, `~/.codex`, `~/.grok`). Your earlier Kuvo Code sign-in and its conversations move over by themselves when you update; if you were already signed in there, the earlier one stays as an added account named "Earlier sign-in".
- Slash commands are gone. Typing "/" no longer opens a list of commands, and a message starting with "/" or "!" goes to the agent as you wrote it, so a coding agent's own commands (like Claude Code's) reach it as typed. /goal, /loop, /plan, /autopilot, /review, /btw, /handoff and /compact, "!" shell commands, your own commands and Settings › Commands are removed; the side chat is in the side panel's New tab.
- The side panel's New tab lines its tiles up in two even columns.
- Sending a message is seamless: what you send shows at once where it goes (the conversation for Send, the queue over the composer for Queue for After This Run) and stays there until the agent has it, never disappearing or jumping between the two, with no "Sending…" wait. A message you steer into a run leaves the queue at once. If your computer restarts or the connection drops while sending, Kuvo checks with it and finishes the send by itself, instead of saying its outcome is unknown.
- With two or more accounts on Claude Code, Codex, Cursor, Grok or Antigravity, the model picker lists that agent's models once, under an Account row showing the account's name and plan. Open the row to switch accounts (with seven or more, type to filter). A new conversation runs on the account you picked. A search lists each account's matches with the account's name and plan.
- Messages waiting in a conversation's queue are no longer lost or paused when Kuvo's coding agents restart (an update, a restart): they go once, in order, when the agent is back.
- Supported Claude Code, Codex, Cursor, Grok and Antigravity sessions can carry on through a Kuvo update, including between turns. An older or incompatible holder, or an Antigravity turn whose position cannot be saved, can be interrupted.
- Your computers prepare signed releases while you work. The main switches when all reachable computers are ready, or five minutes after the first is ready, once its own release is ready. Other computers follow the main, and away computers catch up when they return. A release that cannot start goes back to the previous build.
- The title-bar update notice shows while computers get ready or when one cannot update for a reason you can fix. Open its details or use **Try Again** on the affected computer. Staging leaves ordinary work available.
- The title-bar computer picker opens another computer’s sessions, bots, Work Queue and settings through paired SSH or relay. The desktop pairs through its local box. Each computer keeps working with the desktop closed.
- First run is remembered on this desktop device. Get Started visits sign-in and folder selection in order, with the sign-in step skipped when the box is ready.
- Start or open group chats from Bots. The chat shows each bot’s messages and who is speaking, and runs on its own box.
- The box runs its browser on macOS and Linux. Over a supported connection, the side panel shows the agent’s page live.
- The main saves shared settings, device access and Work Queue labels. Unlink ends setup access while retaining local work. Unlink + wipe verifies any required backup and transfers before erasing. The iPhone app is retired.
- The side panel is a strip of tabs that follows the conversation you're in: each conversation keeps its own tabs. **+** opens a New tab page where you can search the folder's files or open a side chat, a terminal or the folder's files. Files open in their own tabs, with the folder's files beside them and a filter. Changes shows each changed file's lines under its name. In a narrow window the panel slides over the conversation.
- Click a file's name in the conversation to open it in the side panel, or a step's lines added and removed to open Changes. In the conversation's Outputs, a background process opens its output in a tab as it prints, with Stop; Subagents opens a tab listing those at work and those done, where you can read each one's conversation; side chats open in their own tabs, and /btw opens its answer there.
- Terminals open in the side panel in the conversation's folder over supported local or relay connections.
- A bot's conversation has the side panel too: open it from the title bar's panel button or ⌥⌘0, and a side chat or anything else from its Outputs opens beside that conversation, rather than only in Sessions. Each conversation, a bot's included, keeps its own tabs.
- A bot's conversation has one header, as a session's does: the title bar shows the bot's face, its name and its job, with Bot Settings and its Outputs at the right, and the conversation gets the room the second header took.
- The side panel's tabs keep their whole names, up to a limit, instead of shrinking to icons once there were four; where they don't all fit, the strip scrolls.
- A side chat's composer looks and lines up like the conversation's own.
- The conversation's Outputs no longer lists the conversation itself under Sessions. It shows "Loading…" until every part has arrived, and one calm note when there's nothing yet. Click a section's heading to fold it, and it stays folded while the conversation is open. Subagents fit on one row, with their icons and how many are working and done, and open the side panel's Subagents tab. Side chats are listed too. Provider icons sit without the dark circle behind them.
- Outputs now include pictures an agent read to show you, such as a screenshot it took and then looked at, and each file is listed once however the agent reached it. Two files with the same name show their folder beside them.
- Pictures in a conversation or in Outputs open in the image viewer again after you switch to another computer and back. The viewer centers the picture's name at the top.
- A new Library (the books icon in the rail, ⌃7) keeps what was handed over to you on all your computers: files an agent showed you, pictures it made, and files you attached. Browse it by bot or by your own sessions, by kind (Images, Documents, Pages, Other), as a grid or a list, and search it. Pictures open in the image viewer; documents and pages on the computer you're looking at open in the side panel, beside the conversation they came from; other files open in their app. **Show in conversation** jumps to where it was handed over, and **Remove from Library** takes it out of the Library without deleting the file. A computer whose Kuvo is older just doesn't show its part until it updates.
- A step that failed now reads as one short line, like "Ran 1 command · blocked", with a small warning mark. Open the step to see everything the agent was told. This works for every agent.
- A subagent is listed under the session that started it while that session is open, or while the subagent is working. Opened, it shows the model it really runs on and the approval of the session that started it. If a subagent can't take messages, it says so and offers to open the session that started it.
- **Show more** in a long project now adds a page at a time: 10 more, then 20, then 40. Sessions that are working or waiting on you come first, then the most recent.
- The relay lease selects the main computer. Computers shows it with **Change…**. Older setups move over while keeping their members.
- **Remove…** on a computer always offers what that computer allows: Unlink or Unlink + wipe for a computer in a setup of several, and Wipe This Computer only for the last one. Before, a computer whose setup hadn't loaded yet could be offered only a wipe.
- **Try Again** on a computer that can't update now works for every computer in your setup, including one this Mac doesn't reach directly: your computers pass it on.
- With only one computer, you can change setup-wide settings (personalities, your time zone, labels) while Kuvo's relay can't be reached. They no longer wait for "the current owner".
- A conversation of any age on another of your computers is found from every computer, so an agent's tools, the Work Queue and a client still pointed at the old computer reach it there.
- You can unlink your main computer. Kuvo first makes another computer main, one that's always on where there is one (to choose it yourself, use **Change…** first), then unlinks it, even while another of your computers runs an older version.
- Insights is rebuilt as one calm page: the period's cost, tokens and cache rate with the change from the period before, one trend line, and a ranked list by bot, provider, model or computer. A bot's row includes every session it oversees, subagents included, and opens to show them. Click any row to narrow the whole page to it, and the crumbs at the top take you back. Up to three sessions that stand out are listed with the reason. Each model now shows under one name.
- Antigravity's limits no longer show as all left while Antigravity is running. If Google reports a pool as unused but its models ran on this computer since, Kuvo shows that pool's limits as unknown and says why, and shows Google's numbers again once Google counts the use.
- Moving or restoring a conversation opens managed attachments at their new location and preserves quotations, command history, and queued prose.
- Independent edits in different parts of long session and Work Queue notes can now merge without asking you to choose between them.
- Insights keeps past calls under their original computer after you replace it. Restoring or syncing those calls preserves their original account and counts each call once.
- Computer backups can use an enrolled computer reached through Relay. The receiving computer keeps encrypted copies, and the recovery key stays with you.
- An in-progress Relay backup can resume after the receiving computer updates. Once a backup point is erased, a delayed commit cannot publish it again.
- A revoked computer that used Relay backups can finish a pending wipe after you choose and verify a separate export. Kuvo reports the wipe as complete after the source confirms erasure.
- Work Queue attachments with names ending in `.new`, `.lock`, or `.tmp` survive backup and restore.
- Computer backups keep session attachments with names like `.keep`, `yarn.lock`, and `report.db`. If a Work Queue attachment is missing or incomplete, a requested export puts erasure on hold.
- When a backup destination disappears during shutdown, Kuvo keeps the source data and waits for verification before finishing the wipe.
- Backups made with the current Box reopen recovered attachments from their transcripts, even when the replacement stores them at different paths. The restore report lists known missing attachments and artifact versions.
- On a computer without the app, its owner can configure backups and read the restore report with `box backups`. Backup previews list dirty and untracked Git files in selected project folders.
- Add an unlinked computer back after it restarts. Previous revocations still apply. If you created or edited work independently after unlinking, use Merge Setups.
- Merge an independent setup into another setup. The computer joins with its work, devices and shared settings, and the retained setup keeps its primary.
- A client can use SSH or relay to reach a computer. Auto uses verified SSH access when it is available, then uses the relay. Each client keeps its own choice for each computer.
- A fresh Kuvo installation makes this computer the primary of a new setup. The installer can offer to reinstall on this computer after its last setup was wiped.
- Adding a computer can copy the sign-ins and keys you choose each time. An unconfirmed choice leaves credentials on the computer that already holds them.
- Kuvo’s box can add a computer from any connected client. Your main computer can set it up over SSH, or you can run the installer on the new computer and enter a private code from a connected client.
- Usage rings keep updating while the coding agents restart. Settings › Accounts and the rings pick up sign-in changes while the app is open. Reading Codex usage is independent of starting Codex. Antigravity reads its own quota and shows the pool closest to a limit, so a heavily used pool stays visible even when Gemini's pool is free.
- Your agents can read and update any Work Queue item across your computers. Item history names the agent and conversation that made each change. Agents can restore items they or another agent deleted within 30 days.
- In the desktop app, bots keep showing what they’re doing when Sessions can’t load. A bot shows Offline when its own computer stops answering, and returns to its current state when it answers again.
- The box command `box labels restore` restores saved Work Queue labels with their original IDs so existing items show them again. Use `--dry-run` to preview what it would restore.
- Settings › Usage now shows plan limits in compact account cards. See how much you’ve used, when each limit resets, and which computer supplied the reading. Old readings are marked, and failed readings say what you can do.
- When a computer's coding agents restart, after an update say, nothing says they aren't running any more: what you ask waits a few seconds for them, and the usage rings keep their last readings. If they're really down, Settings › Accounts, the line above the message box and the rings say why in one sentence, with **Try Again** where that helps. Each computer now repairs Kuvo's own programs from the update it runs, by itself, should anything change them: a machine where an older Kuvo on a Mac had put back an old copy of the coding agents, which kept them from starting, gets the right ones back.
- In the desktop app, a message replying to several quotes now shows each of your answers under the quote it answers, in the order you wrote them, as the composer showed it. Before, the quotes were stacked at the top and your answers below them. (The agent always got them in the right order.)
- Notifications now say what's asked in a few plain words, not the raw command: a bot's permission asks to "run du" or "edit notes.md" instead of printing a whole command line with its paths and flags, a failure gives its reason only where it's in words, and every notification is cut at a word to a short line. Because that line no longer shows a command in full, a notification's **Allow** buttons appear only where its words say everything it covers; otherwise click it to see the request in the conversation and answer there.
- On a Mac that came from Kuvo Code 0.7 or earlier, Kuvo now opens and updates without waiting on a macOS Keychain question. Before, each update could sit unfinished until you answered (or noticed) a Keychain prompt about your old saved sign-ins. Those sign-ins are no longer read while Kuvo opens or updates: they stay in your Keychain, as they were, until they're brought into the vault.
- In Settings › Accounts, Codex and Grok on a Mac now offer **Sign Out** (it signs them out in Terminal too, and says so first), and an agent whose sign-in ended can be signed out too. An account you added offers only **Remove Account**: signed out and forgotten. Sign Out and Remove each ask first, in words that say which it is.
- The usage rings beside the sidebar and in the menu bar show the accounts signed in on each computer. The rings update as soon as a plan changes or a new reading arrives. On a Mac, the Claude Code ring fills as soon as Claude’s first reply reports its limits, and signing out removes the ring right away.
- Pasting a Claude Code sign-in code on a Mac now submits it. In the desktop app, a sign-in with a pasted code shows success once the box confirms the connection.
- A machine you set up from more than one of your Macs (or first from Kuvo Code 0.7) is no longer listed under "Shared Machines" as someone else's: it's one of your computers on each of those Macs, under **Computers** with what runs there, and its bots, wake-ups and time zone work with your other computers again. It sorts itself out once the machine updates; there's nothing to do.
- In the desktop Work Queue, paste or drop images into a new item or its description while editing. Images stay with the item, including on another computer, and open from thumbnails in the image viewer.
- A bot conversation now offers connected API-key providers such as OpenCode Go in its model picker. Connecting or removing a provider refreshes the list without restarting. When changing engines requires Edit Bot, the picker explains where to do it.
- Desktop menus and cards appear with a brief slide and fade; active progress labels gently pulse. These respect Reduce Motion.
- Kuvo in the menu bar shows every one of your computers, not only this Mac: each with whether it's reached, what's at work and what needs you there, and the limits of the accounts signed in there. The count beside the mark adds up all of them, and the dot shows when something needs you on any. Click a computer or a session to open it in Kuvo. **Open Kuvo** opens the copy of Kuvo you last used, never an older one left on your Mac. **Stop Kuvo on this Mac…** still stops this Mac alone.
- When Kuvo's engine starts again after a crash or a hang, or for an update, your Claude Code, Codex and other coding agents' turns no longer end: they finish where they were.
- If Kuvo's coding agents' bridge crashes, a Claude Code (2.1.268 or later), Codex or Grok turn no longer ends with it: the agent keeps working, and the bridge that starts again picks the turn up where it is, asking you once more anything that was waiting for your answer. Cursor worker turns can also resume after a bridge crash. Antigravity turns resume through planned updates. Stopping Kuvo stops them all.
- Kuvo Helper starts again by itself on the new version after an update, and after a crash, so Kuvo on your Mac doesn't vanish until your next login. This update moves the Kuvo Helper you had before to the new version too, a moment after it's in place, without logging out: the menu bar shows what's new right away, and what's running keeps running. **Stop Kuvo on This Mac** still stops it until you start it again.
- Kuvo no longer leaves extra copies of its engine running on your computer after an update or restart went wrong: the next start stops the ones it started before.
- If Kuvo Helper on your Mac had stopped (after Kuvo was turned off, or the app was replaced by hand), opening the desktop app or clicking **Try Again** starts it again, instead of waiting for a Kuvo that never answers.
- Older computers remain usable where their box supports the feature. Kuvo shows available updates and uses the box’s explanation when it cannot open an area.
- In the desktop app, your bots come alive wherever they appear: in the sidebar, a conversation's header, group chats, the Work Queue and their own page. Each shows what it's doing: calm and blinking now and then at rest, eyes down at its work while working, a small orbit while thinking, looking at you when it needs you, a stop bar when it's blocked by an error or a usage limit, a short celebration when it finishes, and asleep while paused or far from its next wake-up. Finished and blocked stay until you open its conversation, on any of your devices. With Reduce Motion on, each shows a still pose. The spinner and count beside a bot in the sidebar are gone: the bot says it. Looks are calmer, all bodies the same size, with three new ones (loaf, capsule and dome).
- The desktop app opens again where you left it, even after a crash: the computer you were on, the part of the window in front (Sessions, Bots, the Work Queue or Computers), the conversation or item open in each, and the sidebar shown or hidden. Each computer remembers its own place. A conversation that's gone, or a computer that can't be reached yet, opens on the list instead, and opening from a notification still goes to the notification's conversation.
- In the desktop app, every place you pick a model (the composer, a bot's settings, Settings › Models) uses one picker, as 0.7's: your starred models and each provider's logo down the left, **Search models…** at the top, each model's name over where it's from, ⌘1… on the first rows, and a ☆ on each to star it. It opens at once and stays smooth with hundreds of models. ⇧⌘M opens it from the composer. Effort is its own pick beside the model, offering only the efforts that model has.
- Starred models are kept by Kuvo on each computer rather than in the app, so they're the same wherever you pick a model for that computer. Moving from the earlier Kuvo Code brings your starred models along.
- The composer's picks (mode, model, effort) no longer have arrows beside them, and they sit on one line with the paperclip and Send.
- Your Linux machines and other computers set up by your Mac get their Kuvo updates again. An earlier Kuvo Code app opened by mistake after you moved to Kuvo 0.8.0 no longer stops your Mac's Kuvo from updating them: it changes nothing now, so quit it and move it to the Trash.
- An older computer's page in Computers shows one card: what's true now in plain words, and the button that moves it on (**Update Now**, **Try Again**, or **Set Up Over SSH…**), with how the update is going in that same card. Rows that would only say "Not said yet" are left out.
- A computer that can't be used yet (its Kuvo is older, or it can't be reached) shows why in every area, with **Update Now** or **Try Again** and **Switch to** one of your computers that works, instead of empty lists.
- When a machine's usual address doesn't answer (a home network's while you're away), your Mac tries its other addresses, like its Tailscale one, before saying it couldn't reach it, and says so in plain words.
- In the desktop app, pictures you send show as small thumbnails on your message (at most 240 points on their longest side, their shape kept), from the moment you send them: while sending, waiting for the agent's next step, or if they couldn't go. Click one to open it larger, with ← and → through every picture in the conversation.
- In the desktop app, what the agent does between its replies folds into one line ("Read 4 files, ran 2 commands, searched once"), evenly spaced; click it to see each step. The step under way shows on that line, and a step that failed shows even when it's folded. Kuvo's own tools and other MCP servers' read in plain words ("Started a session", "Linear · List issues") instead of names like `kuvo-browser_start_session`.
- In the desktop app, a message from another agent, or news from a session it started, shows as a card from it again (who it's from, its first line, the time, and **Open** to go to that conversation), not as a bubble of yours. Click it to read all of it.
- A bot no longer gets a session's report twice: when the session already sent it as a message, its finish adds nothing. And when you talk with one of a bot's sessions yourself, its answer to you no longer reaches the bot as a report.
- In the desktop app, a wake-up shows as a card of its own, like a message from another agent (an alarm clock, **Woke up** and its summary; click it for the whole note), instead of as a message of yours. News from a session says what happened at a glance: "<session> finished" with a check, a question, or a warning.
- Opening Work Queue clears its rail badge on this device; only Needs you items updated afterward count again. Editing an item already in Needs you also makes it count again.
- Your settings now lists the keyboard shortcuts Kuvo uses, lets you choose the Side Panel’s first tab, and keeps your anonymous usage choice under Privacy. Nothing is sent yet.
- In the desktop app, ⌘V in the composer attaches a copied screenshot or picture, and files copied in the Finder, as 0.7 did, instead of doing nothing or pasting their names.
- In the desktop app, files and pictures you attach to a conversation on another computer now reach it: they go with the message. If one can't be sent, the message says so, with **Retry**. Each picture you attach is named where you're writing ([Image 1], [Image 2]…), as in 0.7, so you and the agent can say which one you mean. A picture dragged from Notes no longer makes macOS say Kuvo is accessing another app's data.
- The desktop app shows pictures in conversations, as 0.7 did: the ones your messages carry, the files an agent shows you, images it makes, and pictures in its replies. Click one to see it larger, with ← and → for the others. One that can't be loaded says so, with **Try Again**.
- In the desktop app you can quote again, as in 0.7: select words in a message and choose **Add to Chat** from its right-click menu, or right-click a message and choose **Reply**. The quote sits above the composer, goes ahead of your answer when you send, and shows as a quote in your message.
- In the desktop app, the button that takes you back to the latest message shows whenever you've scrolled up, not only once something new arrives.
- Updating Kuvo on your Mac, or on a computer it set up, tries again by itself when a download drops or a try fails before anything changed, rather than waiting for you to tap Try Again.
- Text carets blink while typing fields are focused, project folders keep open or closed folder icons in Sessions, and a title-bar button or ⌘B shows or hides the sidebar (⌘0 still works).
- The usage rings in the desktop app and in Kuvo's menu bar item now fill with what's **left** of each limit (a full ring means all of it is left), and say "62% left"; the desktop app's card and Settings › Usage say it too, with when each resets. The card opens to the right of the ring you rest on, so the rings below stay in view, and clicking on it no longer clicks what's under it.
- A plan that has ended (a Cursor or SuperGrok subscription that isn't active) no longer shows as a ring, in the app or the menu bar; Settings › Usage lists it as "Plan ended", and agents are told it ended.
- **Kuvo is in the menu bar** on a Mac, for as long as it runs there, with the desktop app open or not: its mark shows how many sessions are at work and a dot when something needs you. Click it to see what needs you, what's at work and your plan limits' rings, to **Open Kuvo**, or to **Stop Kuvo on this Mac** (asked first while something's at work or the app is open, whose window closes too; it starts again when you open Kuvo or next log in). The first time you quit the desktop app, a note says Kuvo keeps working and where to find it.
- Moving from an earlier Kuvo Code no longer says your Keychain is locked when it isn't. When macOS needs your OK for Kuvo to take this Mac's keys along, it asks: enter your Mac's password and click Always Allow. If the keys still can't be taken along, Kuvo says so in plain words.
- Moving from an earlier Kuvo Code now stops whatever of it is still running in the background first, and if something changes your sessions while they're copied, Kuvo copies them again by itself instead of stopping. It no longer stops because another program only looked at your sessions. If another app keeps using the earlier Kuvo Code's files, Kuvo names that app so you can quit it.
- Allowing Kuvo Helper in System Settings while setting up no longer quits Kuvo on a Mac with a Touch Bar. The small window with Kuvo Helper's icon to drag in stays where it is, or where you moved it, from one permission to the next, and no longer takes the keyboard from System Settings.
- Settings › Agents no longer has macOS say it prevented Kuvo from accessing data from other apps: listing Claude Code's agents no longer looks into other apps' folders.
- The setup and moving screens call the app Kuvo ("Moving to the new Kuvo", "Open Kuvo"); the earlier app is called Kuvo Code 0.7.
- The desktop rail puts Bots above Sessions (⌃1 and ⌃2). Opening a bot goes straight to its chat; Bot Settings opens from its header.
- Coding agents offer Add Another Account, with a separate sign-in; cancelling removes the unfinished account.
- On a Linux computer, Kuvo's own tools (starting sessions, messages, the browser and the rest) no longer all disappear from a conversation when Kuvo there can't answer one of them.
- On a Mac, the engine and what your agents run get what your login shell sets up again, as in Kuvo Code 0.7: keys and settings you export in `.zshrc` or `.zprofile` (a provider's key, `JAVA_HOME`, a proxy), and `{env:NAME}` in a server's settings; and the SSH agent macOS runs for you, so `git push` over SSH works with keys you added to it. Commands you allow to run outside the sandbox, and those using vault values, get the same.
- On a Mac set up fresh with the desktop app, the commands agents run find your own settings and sign-ins (`gh`, npm, git's), as on your other computers.
- Bots moved from Kuvo Code 0.7 remember their group chats once, kept up to date, rather than keeping an old copy beside the current one.
- When the engine on your Mac keeps stopping, Kuvo says when it will try again, rather than that it's starting.
- The desktop app's composer has the mode menu (**Ask First**, **Accept Edits**, **Auto**, **Full Access**; Full Access asks once on each computer the first time you pick it) and, for a new session in a project, **Local** or **Worktree**. Over the composer, bars list what runs that the conversation doesn't show as it happens: a bot's sessions at work (with how many asks it answered and the tokens used today, and **All**), the subagents at work and the commands left running in the background, each with **Open** or **Output** and **Stop**. They go once nothing runs.
- The desktop app has a full menu bar, as Kuvo Code 0.7 had: Kuvo (About, Settings…, Accounts…, Services, Hide, Quit), File, Edit (Undo, Redo, Cut, Copy, Paste and Select All, in text fields and a conversation's text), View (the sidebar, the panel, Changes, Files, the areas, Back and Forward, light and dark), Window and Help. With the Window menu, macOS's own window tiling now works: **Window › Move & Resize**, and fn-⌃ with the arrow keys. New keys: ⌘B (with ⌘0 as an alias) shows or hides the sidebar, ⌘, opens Settings, ⇧⌘K Accounts, ⌥⌘U the Work Queue, ⌘M minimizes and ⌘H hides Kuvo.
- Settings › **Skills** and **Commands** are in the desktop app for each of your computers. Create and edit skills and commands, install a skill from a GitHub repository and folder. Restore deleted skills.
- The desktop app uses Sparkle for its own updates. **Kuvo › Check for Updates…** checks now. Settings › Updates has the app version, automatic update preferences, beta opt-in and a separate **Check for Updates** for your computers.
- Your settings in the desktop app now has **General** and **Notifications**. General's **Open code and text in** picks the editor a file opens in, and a file shown in Files on this Mac has **Open in** (your editor) at its top. Notifications shows a notification when a session on any of your computers finishes or asks you something while Kuvo isn't in front (clicking one opens that session), with a sound, a count of what waits for you on the Dock icon, and a button to macOS's notification settings; each can be turned off. Your theme is now kept across restarts too.
- Your settings › **Appearance** in the desktop app has **System** beside Light and Dark, following your Mac's light or dark as it changes (new installs start in it), and **Text size**: Small, Default, Large or Larger, for conversations, the sidebar and the rest of the app, changed at once.
- Settings › Git, Worktrees and Storage in the desktop app are laid out like the rest of Settings: one card per group, fields saved when you press Return or click away (no Save buttons), commit and pull request instructions in full-width boxes, one worktree folder field showing the default, and Storage shows how much Kuvo takes on the computer as a bar with a breakdown.
- Allowing Kuvo Helper in macOS (Screen Recording, Accessibility) is now a step when you set up Kuvo or move to it, each with its own **Open System Settings**, instead of a banner in the window. **Not Now** skips it; Settings › This Mac still shows how each stands.
- Adding a Mac with Kuvo Code 0.7's sessions asks you to update it there first, unless Kuvo is already set up on it as a machine. Make This Mac Its Home and Same Computer As have been removed. Moving saved sign-ins into the vault now removes their Keychain copies after checking they arrived safely; any it can't be sure of stay in the Keychain, and Kuvo says how many.
- Settings › **Agents** is in the desktop app: the built-in agents (Build, Plan, General, Explore) and your own, each with a switch and how it's used. **New Agent…** and **Edit…** open a form for how it's used, its description, model, instructions, what it may do and rules for particular commands, files or sites (one a line, like `Run commands: npm test *`); a built-in agent you changed says so and has **Reset to Built-In…**, and your own have **Delete Agent…**. Agents in `~/.claude/agents` on that computer can be imported from **From Claude Code**.
- Settings › **Vault** is in the desktop app, for each of your computers: what agents are **Waiting for You** for (**Don’t Allow**, **Allow Once**, **Always Allow…**, or **Give…** an item), the vault's items with **Edit…** (a value stays hidden: leave it empty to keep it, type a new one, or click **Show** to see what's kept), **Who Can Use It…** (with **Let a Bot Use It**) and **Delete…**, **Add Item…**, **Pause Agents’ Use** and anyone paused, and the latest **Activity**. Showing a kept value, and anything that lets an agent or bot use an item more, asks for Touch ID or your Mac’s password first; taking access away doesn't. A computer whose vault is locked after a restart, or that has no vault yet, says so: the desktop app doesn't keep vault keys.
- With the desktop app, your agents and bots have Kuvo's own tools again: starting sessions and making projects, writing to other agents, wake-ups and a bot's job. Before, agents and bots (new ones, and ones moved from Kuvo Code 0.7) said they didn't have them. On a Mac, agents are told plainly that the desktop app has no browser for them yet.
- Settings › **MCP Servers** is in the desktop app: each server says how it's doing (Connected, Needs sign-in, Couldn’t connect) with its error under it; **Add Server…** and **Edit…** open a form that says as you type what the name will be, whether the computer has the command's program and whether a URL is one (paste a server's setup from its README into the name and the rest fills in); and **Sign In…** shows how it's going under the server until it's done. It's the same for each of your computers, picked at the top of Settings.
- The desktop archived sidebar and Settings › Archived Sessions show the same archived sessions in the same groups and order, including archived bot sessions.
- Removing a computer, or uninstalling Kuvo from it, also takes Kuvo's app on that computer off your devices, so it no longer reaches your other computers; the confirmation says so. Uninstalling from a Linux computer also deletes that app's key there.
- Settings › **This Mac**, in the desktop app, says how Kuvo stands on a computer: that it's running, with **Restart…**; its version, with **Check Now**, or **Update Now** once a newer one is ready; and the **Let my devices connect** switch. On a Mac it also lists what macOS allows Kuvo Helper (Login Items, Screen Recording, Accessibility, Files and Folders), each with a button to the right place in System Settings, so it's where to look them up after **Not Now**. Opened for another of your computers, the same page is under that computer's name.
- The desktop app sets Kuvo up on your Mac itself the first time it opens: the welcome's first card says **Setting up…** beside this Mac, with what it's doing, then goes on to the welcome. Updating from Kuvo Code 0.7, a card of its own lists each step of the move and where it is, and picks it up where it is if you quit meanwhile; if it stops, the card says where and why, with **Try Again**. Once it's done it says **This Mac is ready**, with anything it couldn't bring along, and **Open Kuvo** takes you to your sessions, not through the welcome again.
- When Screen Recording or Accessibility isn't allowed for Kuvo Helper, the program your agents run under on a Mac, the desktop app asks once: **Open System Settings** opens the right list with Kuvo Helper's icon in a small window beside it, to drag in and switch on. The small window closes by itself once it's allowed, and **Not Now** is remembered on that Mac.
- Key sheets in the desktop app say Add Key, Replace Key or Add Another Key with the account’s name; account sign-ins keep Sign In to the account’s name.
- Updating from Kuvo Code 0.7 brings your work along: your sessions, projects, worktrees, bots, group chats, personalities, machines, saved sign-ins and settings move into Kuvo's new place on this Mac. The earlier Kuvo Code's own folder is left exactly as it was, nothing runs until the move has succeeded, and anything it couldn't bring is said.
- Computers, group task states and conversation summaries use display words supplied by Kuvo on each computer, shared across clients.
- A computer known only through another says which one (**Known through devbox**), Settings for a computer that can't be reached says what that means for its settings, and the empty Archived Sessions page says how to archive a session again.
- A newly set-up Mac can add computers and pair desktops through its box. **Let my devices connect** is on for fresh installs and retains a prior setting when one was saved.
- A computer’s time zone is under Settings › Clock. Git and Worktrees stay under Projects, and Archived Sessions and Storage stay under System with their own icons.
- Settings › Storage shows decimal GB and MB, like macOS, while keeping your existing storage budget unchanged.
- The desktop composer runs `!` shell commands on the conversation’s computer and shows their output. `/compact` summarizes the conversation there and shows its status in the conversation.
- **Add a Machine** works in the desktop app, under Computers: give a host from your SSH config or `user@host`, check the host's fingerprint when Kuvo hasn't connected to it before, and watch each step as Kuvo is copied there, started and added to your computers. Your computer does this itself, so it goes on with the window closed. A computer added this way also has **Set Up Again** and **Uninstall** on its page.
- Settings asks before reducing storage enough to remove older copies, and shows storage units, folder choices, Git instructions and archived-session search correctly.
- Antigravity plan limits name the Gemini, Claude and GPT, and Gemini 4 Argon pools separately, with their own available 5-hour and weekly windows.
- Settings separates **Your settings** on this device from the available settings on each reachable computer. The Settings picker changes whose settings you see without switching the workspace.
- Bots no longer have keys of their own: Edit Bot's Keys section is gone, and a bot uses the integrations of the computer it lives on, like any session. If a bot had its own key, its computer removes that key when it updates (from your Keychain on a Mac, from Kuvo's folder on a machine) and the bot carries on with the integration you connected there. If you haven't connected that integration on that computer, the bot tells you so when its work needs it: connect it in Settings › Integrations.
- A Work Queue item opens from any of your computers, whichever keeps it: one a computer no longer lists (an old Done one, a deleted one) is found on the computer that has it rather than reading as not found, and while a computer that may keep it is off or asleep, Kuvo says which one.
- Bots' wake-ups keep the times they had through this update: a machine keeps the time zone your Mac last gave it, and each computer otherwise goes by its own clock, as before. A time zone you pick for your computers goes to all of them, a machine you add later too (picking it in the apps comes with their new Settings). Your Mac's clock moving when you travel doesn't change your other computers. Each computer makes bots from what it keeps itself (its projects, your personalities), and a new bot starts on the model a new conversation there would.
- In a group chat, & offers the chat's own bots first, then other bots and sessions you can name there, ranked by the computer the chat is on, the same on every device.
- In Settings › Accounts, Amazon Bedrock (reached with your computer's AWS credentials or a key) says and offers **Connect** rather than Sign In (also above the composer, for a Bedrock model it can't use yet), and **Reconnect** once its credentials stop working.
- The desktop app opens **group chats** from Bots: each bot's messages under its face and name, who's talking now and what it's doing, a wrap-up's parts with Resume for one waiting on a stopped conversation, and Keep Going once a discussion pauses. Write & (or @) to name one of the chat's bots, or click its face under the field. **New Group** (the + beside Group Chats) and **Edit** change a chat's name, purpose and bots, and Delete asks first. Undo, Reply, meetings and other computers' chats aren't in the desktop app yet.
- The Work Queue files every item under one status (**Needs you**, **In review**, **In progress**, **Waiting**, **Todo**, **Backlog**, and **Done** or **Canceled** once it's closed), with a priority (Urgent, High, Normal, Low), any number of labels you and your agents make, rename, recolour and remove (none are built in), and optionally who it's for and a due day. You can add items yourself and edit their title and description, and search also finds words in descriptions and notes. Statuses and labels take the place of the categories earlier builds had (Next is Todo, Later is Backlog, Parked is Backlog with a **Parked** label, your own categories are labels).
- In Settings › Accounts, what each account says under its name and what you can do with it (Sign In, Sign In Again, Install, Disconnect, Sign Out, Remove Account) now come from the computer the account is on, in the same words on every device. Disconnect and Remove Account ask first in that computer's words, naming it. An agent's own sign-in no longer offers Remove Account, which only an account you added has; a provider you haven't signed in to says **Sign In** rather than Connect.
- The retired Mac app can no longer move Work Queue items or create, rename or remove categories. Use the desktop app’s Work Queue area or ask an agent.
- **Create Pull Request…** is offered only where one can be made: not on the branch pull requests go into, with no branch checked out, or in a repository with no `origin`. Asked for anyway in a repository with no `origin`, it says so before anything is pushed. Discarding a new or moved file you staged and then changed again says it can't be undone, as the staged version isn't kept anywhere.
- Changes you make to a bot while its machine is away are kept by your Mac's background service rather than the app, so they reach the machine once it's back, also while Kuvo's window is closed; a change made on the machine meanwhile isn't undone by an older one that waited.
- Discard Changes in the Changes tab leaves a new file alone if it was committed in the meantime, and says so; discarding a deletion you staged while keeping the file, or a move whose old name has a new file since, now puts what's there in the Trash before the committed file comes back.
- New sessions in every project open as conversations. The project’s terminal-command setting and terminal tabs in the main window have been removed; existing projects keep their names, folders and Run commands. Terminals remain available in the side panel.
- Antigravity's limits and conversation spend are read by your computers with the sign-ins you made in Kuvo, including on Linux, with the app closed. The Antigravity app's own login and history are no longer read.
- The usage panel shows what a plan has beyond its limits under each account: Claude's extra usage, Codex's credits, an OpenRouter key's spend today, this week and this month, and a Copilot organization's credits, read by your computers with the app closed.
- Use a rate-limit reset (Claude's reset grants, Codex's reset credits) from an account's row in the usage panel: Use asks you to confirm in place, and it's used once, on the computer of yours that has the account's sign-in. A Mac's own Claude sign-in can't read resets; they show when one of your machines is signed in to the same account.
- On your machines, an agent goes on in its own browser tab after the machine's browser was idle and stopped, rather than opening a new one.
- Agents can use a reset when work can't wait (`use_limit_reset`): each use asks you on a card in the conversation (Allow, Always Allow for that account, Don't). Always Allow can be turned off in Settings › Accounts, in the account's menu.
- In Settings, use **Accounts** to sign in or add keys on each computer, **Models** for defaults, and **Permissions** for approvals and the sandbox. **Your settings** keeps device-level choices such as appearance, notifications and shortcuts.
- You can inspect attached images, quote part of a reply, and reopen a managed file moved or restored with a conversation. The box keeps what goes to the model with the message.
- Bots keep their wake-ups and work even when the desktop is closed. Sessions, bots and group chats can move directly between their computers. Restoring from a backup preserves supported local records and lists anything it could not recover.

- Work Queue can link items to GitHub issues or pull requests. It keeps one live item per issue through handoff and restore and shows when the linked issue is gone.
- Session archives keep uncommitted worktree changes for restore. Git actions in Changes use the conversation’s box and check for changes made since the last listing.
- **Auto** can ask its reviewer to decide whether to allow work beyond the sandbox. **Full Access** asks for confirmation when first enabled on a computer.
- **/compact** asks the box to summarize the conversation on supported agents. **/btw** opens a side chat for the answer and follow-ups.
- A bot can run sessions or ask another computer to start one using the destination’s models and project settings. Box-owned notifications report what is waiting for you.
- Agents on Claude Code now read everything Kuvo tells them at the start. It had grown too long, so the end was cut off: never to ask for a password in the chat, and how to use the Vault.
- Turning off **Share anonymous usage** now deletes what was waiting to be sent. Before, the last few minutes were still sent first. Only the fact that you turned it off is sent.
- Kuvo Light is calmer: a soft off-white with a breath of warmth instead of white and blue-grey, a sidebar that sits closer to the page, a lighter selected row, and a clear amber for what waits on you.
- In a narrow window the title at the top stays readable: what stands beside it, like “Group Chat”, a project’s name or some of a group chat’s faces, makes room before the title is cut. On Windows a group chat’s title could disappear altogether.
- On a Work Queue item’s page, a note shows who wrote it: a bot’s face or a session’s agent logo stands before the name, and the sessions working on the item have theirs too. An item for a bot on another of your computers shows that bot’s face instead of a letter.
- A computer that’s the only one in your setup no longer connects to Kuvo’s servers to reach other computers. It connects by itself once you add one.
- A usage card at the sidebar’s foot stays open while you press something in it, also one opened through **+2**, and what you press does its work.
- **Archived** has your chats under one **Chats** heading for each computer, newest first, instead of a heading over every chat.
- On the pages of archived sessions and sessions started by bots, pointing at a row no longer opens a preview over the list and the sidebar.
- When sessions nobody used are archived, usage notices and usage caps can be changed on any of your computers, not only the main one. If the main computer can’t be reached, Settings says so by its name under the row you changed, and nothing changes.
- When a change in Settings is refused, the reason stands under its own row instead of over the top of the page.
- A session a bot brings into its group chat may do what that bot may, also on another computer, so it no longer stops for every command. With Full Access that counts where you confirmed it. What it still has to ask goes to the bot first.
- Settings says correctly which of your computers have a model. The menus of models show it before you pick: a model that isn’t on all of them says where it is, like “Only on This Mac”. On a computer without the model you picked for “Suggest what to write next”, Kuvo picks one there, so suggestions still come.
- A bot’s name and its few words have no filled bar behind them while you type.
- **New Skill** and **Ask an Agent to Find It** in Marketplace open the new session on **No project**, and your other new sessions keep starting in the project you last picked.
- The Work Queue’s menus show each bot’s face beside its name, as your bots’ list has it, and the names line up with the labels over them.
- An open app keeps showing your group chats and lists when one of your computers updates before it does, and computers on different versions keep reading each other’s. When something can only be read by a newer Kuvo, the app says so and offers **Restart to Update** once that’s ready.
- Turning off **Share anonymous usage** can no longer be undone by an earlier choice that reaches your main computer late. A computer that was off or away sends nothing until your main computer has said it’s still on, and Settings says so.
- An earlier change to your instructions, a computer’s name or another setting for all your computers no longer comes back over a newer one when the connection is slow.
- Settings › Accounts is easier to read. Each agent’s logo stands once, at its name, and OpenCode’s accounts have their provider’s. A row says which computers an account is on, never where it isn’t, and accounts are in order of their names. It no longer says “OAuth” or “Default account”, calls two keys two accounts, or says “Signed out” when a subscription ended.
- The line under a working agent counts every second, also after the first minute, so a long step no longer looks stuck. With several steps at once it names the one that has run longest.
- An item number like #234 in a group chat is a link again, as in any conversation: hover for the item, click to open it.
- Something too large to send to another of your computers, like files over 12 MB together saved with a Work Queue item there, says so at once. Before, it could go on saying it was saving.

- Kuvo saves only what changed in its lists of conversations, worktrees, running commands and what your other computers have. Before, one change could save a whole list again, up to several MB.
- Kuvo’s logs start again at 1 MB and keep the end of the one before. Records of past messages, removals and moves go after a while instead of staying forever.
- What Kuvo knows of a file an agent made goes 30 days after the file does, unless you pinned it, have it in your Library or a conversation names it.
- Any number of messages and Work Queue changes can wait for a computer that’s away. Kuvo refused more than 200.
- A bot being moved to another computer stays in its place in the sidebar, among your pins and in its open conversation the whole time, on every computer, and its row says where it’s going. Before, it was gone from the lists until the move was over. Bots are now in the order you made them, Chief first, whichever computer each is on.
- After a bot moved to another computer, what it’s told about its memory there comes with the memory itself. Before, it could read as if its memory were empty. Its watches run in its own folder there at once.
- Kuvo writes much less to the disk in a long conversation: a turn saves its own Undo notes, not again those of every turn before it. Conversations you only looked at no longer leave two extra files each on the disk, and the ones there go as you next open the conversation.
- A change in the Work Queue saves only what changed. A new note on a long item is one short entry on the disk; before, the whole item was written again, with all its notes and history.
- A Work Queue item with very many long notes, over about 6 MB together, now reaches a computer that doesn't have it yet. Before, that computer never got the whole Work Queue, and nothing said so.
- A computer that becomes the main one waits for a long Work Queue to arrive over a slow line. Before, after half a minute it went on from its own older copy.
- A bot can be made, changed or suggested with an effort on a model of an OpenCode account, like OpenCode Go. Before, Kuvo said that the model’s efforts can’t be read now, or asked you to sign in.
- When you tell Chief you’d like someone for work that repeats, it suggests a new bot on a card more reliably, instead of taking the work into its own job. The card’s job says where the bot finds its files.
- In a group chat, the bot that leads finds its way faster: it may call the others by name, a question goes to what that member was to answer, and each step says what comes next.
- A member of a group chat that was deleted is shown as deleted. Before, its row said “Checking…” for good.
- Kuvo’s own help knows more: installing with one line in a terminal, what happens at a plan’s limit, how to keep a Mac awake, and more fixes for common problems.
- Marketplace opens on its front page, where you left it, never on the last skill or integration you looked at. Only something half done there comes back as it was: a sign-in, ticked skills or words you hadn’t sent.
- A page in Marketplace, the Library or Insights says where it belongs before its title, like “Marketplace › Release”. Press that word to go up to the front page. Back still goes to where you were.
- A Work Queue item says the list you opened it from before its title, like “Design › Fix the sign-up form”. Press it to go back to that list with its label and filters, scrolled to where you were.
- Keyboard shortcuts keep working after you press a button that then goes away, like Sign In on a service's page. Before, they did nothing until you clicked somewhere.
- A long Work Queue title shows in full on the item's page in a narrow window. Before, its beginning was cut off.
- When the power goes or Kuvo quits while an agent is getting a message, and the agent can’t say whether it has it, that message waits for you as not confirmed and what you queued behind it goes on. Before, the queue could stand still for good, and a rented computer never went to standby.
