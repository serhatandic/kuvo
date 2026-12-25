# Changelog

What changed in each release, for people using Kuvo Code. Add changes people would notice under
Unreleased, in plain words about what they'll see, as part of the change itself. Before a
release, Unreleased is renamed to the version; the release notes come from that section.

## Unreleased

- A file you send to a session on another computer can be up to 50 MB, instead of about 4 MB. If the connection drops, it goes on from where it stopped.
- Files you attach stay as long as their conversation. They used to go after 14 days, and a picture pasted into something you hadn’t sent yet after a week.
- On a Mac, a picture that a conversation, your Library and an agent’s files all have takes its space on the disk once. Deleting it in one place leaves the others as they are.
- Deleting a conversation that has files no longer reads all your other conversations each time, which took up to a minute with thousands of them.
- When a file an agent made is deleted, Kuvo keeps its last copy for 30 days, then clears it. It keeps the copy for good if the file is pinned or an agent showed it to you. Settings › Storage says so.
- Kuvo keeps its list of the files your agents made once instead of twice. On a busy computer that frees more than 100 MB.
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
- The Work Queue is saved more safely and with less work for your disk. A change to an item, with its links and history, is saved whole or not at all, even if your computer goes off in the middle of it, and it’s never made twice.
- What a session asks the bot or session that started it no longer asks you too. You see it, and hear of it once, when its starter gives it to you, ends its turn without an answer, or can’t run. In the session itself you can always see and answer it.
- A bot’s work can be read again while the bot itself is at work.
- The skills of a bot you bring over from another app work with every coding agent, stay that bot’s own and move with it.
- What waits over the message box is one block now: a folded question is its first line, and your waiting messages follow, all with the same height and edges.
- A question never takes more than about half the chat. A long one scrolls inside its card, and its choices and buttons stay in sight.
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
- When an agent proposes a bot that would run on another of your computers, the card says so at once: “Runs on Lab”. It was behind Details before.
- **+** in the sidebar makes everything new: a session, a bot, a group chat, or a project from a folder.
- Where a new session starts is one list of every project on all your computers. Pick one and the session runs on its computer. Type to find one by name, and add one with **New Project…** right there: it’s picked as soon as it’s made.
- Settings › Permissions is one page for all your computers. Choose how new sessions start, Full Access too, and let one computer be different.
- In Settings › Permissions you can name a command, a file or a website and say never ask, always ask or never allow. It holds in every session, in Full Access too, and the row names the agents it can’t hold for.
- **Asked Most This Week** in Settings › Permissions shows what your agents asked you about most, on all your computers. **Stop Asking** ends it for every session, with **Undo** beside it. The counts stay on your computers.
- **Never ask** for a command in Settings › Permissions also holds where an agent runs it from another folder or together with other commands you never want to be asked about, as in `cd site && npm test`.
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
- Try Again now appears beside errors in Accounts and other settings, Marketplace, group chats, the Work Queue and the Move menu. A bot’s page also fills in missing sections when a computer reconnects. If Mark All as Read fails on some computers, Try Again asks just those computers.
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
- You can add a computer over SSH even if it has Kuvo Code 0.7 sessions. Those sessions stay where they are.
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
- When your main computer is away, Kuvo tells you immediately if you try to rename or unlink a computer or add one over SSH. It also tells you when to try again.
- Accounts numbers unnamed accounts before sign-in and shows which account you’re removing.
- Bots hear when a session pauses at a usage limit and get its report once it resumes and finishes.
- You can save a Vault item only on this computer while another computer is waiting for an update. Kuvo Code names the computer when shared changes have to wait.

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
- When the Vault or a move has to wait for a computer with an older Kuvo Code, Kuvo names it and says it updates by itself, instead of asking you to update it.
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
- Signing in to a server in Settings, or to a coding agent's account, for a server or sandbox no longer tells you to open Kuvo Code on that computer when its sign-in page starts on that computer itself. The page it leads to opens in your browser here, and the sign-in is kept on that computer as any other is. An expired sign-in on another computer now points you to that computer's Accounts in this app.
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
- A busy computer keeps far fewer idle threads in the background (at most 64 for short file and disk work, where it once grew to hundreds), so it uses less CPU when idle. Long waits (adding a computer over SSH, backups, vault commands and the Keychain, deleting conversations, installing an agent's packages) no longer hold up that work, so a message you send still goes at once while they run. An agent's packages that stop downloading now give up after 15 minutes with "took too long. Try again." instead of waiting for good.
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
- Remove on a coding agent in Accounts now takes it out of Kuvo Code only: it leaves Accounts and the model picker, but its program stays installed (even one Kuvo installed) and a sign-in it shares with Terminal stays signed in. The confirmation says which. Accounts you added to it come back when you add it back.
- Integrations no longer stack a banner per computer over the list. Each integration's row shows a dot per computer (signed in, not yet, refused, away; hover names it) and a button that says what's missing, like "Sign In on hetzner", "Sign In on 3 More" or "Reconnect on hetzner". The button opens the integration's sheet with those computers ticked, and signing in then goes one computer at a time, saying which one, what's next, and how it ended. A Not Signed In filter beside Added lists only what's still missing somewhere, and rows signed in on every computer just say "Signed in". Integrations that use a token work the same way: you paste the token once, it's checked with the service, and only then saved, sealed, on each computer you tick, including servers and sandboxes without the app. Each of those computers checks it too, so Signed in means it works there; a token the service refuses is saved nowhere and stays in the field to fix, and a row that wasn't saved says why, with Try Again.
- A rented computer you're given (not bought) is rented from Plans like a bought one, without a checkout: Plans shows its plan on sale to you, and the rented computer joins your setup by itself.
- A computer's Work Queue no longer says "The Work Queue is still updating its copy. Try again in a moment." while it takes the main computer's items: lists, items and agents' Work Queue tools answer with the whole updated copy at once, and writes go through. A computer joining a setup with a large Work Queue gets its copy about ten times faster (1,200 items in under 2 seconds instead of about 16).
- Plans is redone to help you choose: one compact page with the headline, a strip showing your computer asleep beside an always-on sandbox of the plan you pick, the plans side by side as cards with big launch prices and what each gets you, and the recommended plan picked from the start. A bar at the bottom always says what you'd pay, with Continue to Payment; while sales are paused, Notify Me When Sales Open puts you on the list for the plan you picked. Each plan's words come from Kuvo Account, so they can change without an update.
- Kuvo Code now tells you once, in a small card at the window's bottom right, that it shares anonymous usage data: counts of which features are used and how well they work, and the domains of sites its browser opens, tagged only with random IDs; never your prompts, code, files, paths or names, and nothing from other tools. Learn more opens the privacy page. Keep On closes it with sharing on, and the quieter Turn Off beside it switches sharing off. The card stays out of your way and closes by itself after about two minutes of you having Kuvo in front (not while the pointer is over it), leaving sharing on; its × does the same. Nothing is sent before it's shown, on a new install and on one updated from an earlier version alike. You can change it any time in Settings › Privacy. See everything it sends in [docs/telemetry.md](docs/telemetry.md).
- In a conversation's composer, ↑ and ↓ step through the messages you sent before, like a terminal's history: ↑ from an empty composer or the first line goes back, ↓ from the last line goes forward, and past the newest (or with Esc) what you were writing comes back. Messages still on their way or waiting in the queue come first. A message brought back has its pictures, files and the agents it named with & where they still exist; sent, it goes as a new message, and what you were writing comes back after it.
- A command you stop while it runs keeps the output it showed, folded to its last lines like a finished one's, with "stopped" on its row, instead of only "Stopped." The same for every coding agent that shows a command's output as it runs (Claude Code shows it only once it's done).
- A computer with many projects, wake-ups and Work Queue items does less work in the background: a changed file is checked only against the folders it is in, wake-ups stop looking at every file again when nothing changed, the waiting count reuses what the Work Queue already read, and mail from your other computers no longer re-reads saved files each time. A computer whose Work Queue items moved to the main computer no longer counts them as waiting there too.
- A conversation on another computer opens faster: its page, whether it's working and what your messages are made of come in one answer from that computer, instead of three waits in a row.
- A message sent to an older conversation while it's being moved to the new storage, the first time it's opened, waits for the move and is kept, instead of failing after a second.
- A read of a conversation on another computer, and your answer to a bot's question, reach the agent waiting on them as soon as they come instead of at its next once-a-second look. An answer to a message sent from another computer is picked up as soon as its words are saved. A change to a conversation's notes no longer waits up to 30 seconds on a lock an older version of Kuvo Code left behind.
- An OpenCode command's output shows as it prints, as Codex's does, instead of only once it's done. With an older OpenCode it still shows when the command ends. Claude Code doesn't say what a command prints until it ends, so its commands still show their output then.
- Activity holds up with hundreds of sessions, side chats, commands and outputs: each section shows its first five and "Show all", which opens all of them in a list of their own; headings say what waits on you first and keep it whole; commands keep their ends; finished subagents are counted; and in a small window the card narrows so the chat stays readable.
- Adding a computer over SSH that stops part way now removes the sign-ins it copied there from that computer's OpenCode (only those; any it had stay), as it says it does. Where they can't be removed, it says they stay in OpenCode there. Its progress shows installing OpenCode, starting it and copying as their own steps, so a failure shows under the step it happened in.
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
- Signing in to an integration on a Linux computer, or a Mac without the Kuvo Code app, works: it no longer fails with "The computer's safe store isn't available". The vault's key there is kept in a file only your account can read, and Settings › Vault says so.
- A coding agent can be removed from a computer, from its ••• menu in Accounts: every account of it is signed out there, the program Kuvo Code installed for it is removed (one you installed yourself stays, and the sheet says where), and it's listed under Add a Coding Agent until you add it back. Its conversations stay, to read; one opened offers adding it back.
- A coding agent can be removed from a computer, from its ••• menu in Accounts: every account of it is signed out there, the program Kuvo Code installed for it is removed (one you installed yourself stays, and the sheet says so in one short line), and it's listed under Add a Coding Agent until you add it back. Its conversations stay, to read; one opened offers adding it back.
- A message an agent sent whose delivery couldn't be confirmed says so, in a quiet line under it once it's opened.
- Mark All as Read reaches every computer that isn't away, including one with only group chats or whose conversations are still loading.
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
- Kuvo Code reaches your other computers through the relay, including coding agent updates. SSH is only for computer setup and recovery; Try Again reconnects when the relay comes back.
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
- The Sessions rail follows unread conversations you can open, including subagents hidden under a project. Press it to open a hidden unread conversation; Mark All as Read says if it couldn’t finish.

- Mark All as Read and opening older conversations work on computers that haven’t caught up with the app’s update; if a computer refuses, Kuvo gives a plain explanation.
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
- A move to a computer that is still starting waits briefly or asks you to try again, rather than saying it needs a newer Kuvo Code.

- New Work Queue items, and changes to them from the app or an agent on any computer, are kept on your main computer, and every computer keeps a copy to list and read from, so the Work Queue still opens while the main is away. A change made while it's away shows at once, marked "Waiting for" the main, and is made there once it's back; an agent whose change it then turns down is told, and so is the bell. The queue's badge counts every item that needs you, not only the first 100.
- A conversation's outputs show from every one of your computers again, however many there are: each computer is asked for the page you see, instead of copying its whole list to the others (a computer with tens of thousands of outputs was never shown elsewhere). A computer that doesn't answer is named ("lokum didn’t answer, so its outputs aren’t included").
- Outputs no longer fill up with what commands copied, checked out, merged or logged: more than 50 files made at once by a command, files that came with other people's commits, and logs and temporary files aren't outputs. Those already recorded are tidied away once, after the update.
- The Library says when it's still getting another computer's items ("Still getting items from mini-local…") instead of showing what has arrived as if it were all, and a search in it asks each of your computers.
- Resting on a usage ring shows a simpler card: one line per limit, with its bar, what's left and when it resets. With several accounts, each is one row named by its own name with its computers beside it, closed until you click it. A limit that's used up or on pace to run out shows in its colour, and the card's foot names up to two of them, with when it's back or when it runs out. Old readings are drawn muted.
- Two accounts of one coding agent now share one usage ring, a row each (it took three before). An account whose sign-in has expired shows Sign In in its row, which opens Accounts. A limit's reset is written short: how long within a day ("2h 10m"), its day and time within the week, else how many days ("12d").
- The update in the title bar is now an icon like its neighbours, with its words on resting there: while your computers update, only a spinner (a warning if one can't update, a check when all are done); for one computer's update, an arrow, with a dot when Update Now is offered. Once the rest are up to date and it has waited a minute for a computer that's off, the spinner turns into a still clock. Its menu lists each computer with its state, the reason only under one that needs you, with Try Again beside it, and what's new once all are done.
- A computer whose other computers talk a lot stays quieter: what's open in the app, and Kuvo's own work behind it, no longer looks again at your other computers for each message between them, only when something there changed.
- Read marks for OpenCode's older subagents are kept and sent to your other computers; the computer can also mark all unread conversations read in one project or everywhere.
- Coding agent update notices name their computer and wait until seen, even if Kuvo Code was closed.
- Mark All as Read: the ••• on the sidebar's Projects header (or a right-click on it) marks every conversation read on each of your computers, and a project's ••• has Mark as Read for just that project. A computer that didn't answer is named.
- An agent's update waiting on one of your computers shows in the bell even if it came before Kuvo Code opened, once, named with its computer, and that computer stops keeping it once you've seen it.
- A message an agent tried to send with a mistake in it (so nothing was sent) no longer shows as a red "Not delivered" with the tool's raw text: it's one quiet line among its steps. "Not delivered" is only for a message that was sent and didn't arrive, in Kuvo's own words.
- Remove Project's confirm has Also delete the source folder, which moves the project's folder to the Trash as it's removed (on Linux, to Kuvo Code's trash folder); where that can't be done now (an agent still working there, say), it says why.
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
- A refused Terminal (or anything else a computer turns down) shows that computer's own words, and no longer says the computer needs a newer Kuvo Code when every computer is on the same version.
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
- When a command Claude Code left running ends after its turn, what Claude Code does next shows in the conversation, and its tools run as your settings say, instead of every one being refused with "Kuvo Code's settings don't allow this" until your next message.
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
- Coding agents can use Kuvo's tools again (the Work Queue, sessions, wake-ups) on a computer updated to the new Kuvo: every call had failed with "Kuvo Code on this machine didn't answer".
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
- Web pages Kuvo Code opens in your browser say they came from the app (`utm_source=kuvo`), so the site can tell. Sign-in pages, signed links and links to this computer open exactly as given.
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

- A computer that has run Kuvo Code on its own, with nothing made yet, can join another setup with an installer code.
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
- A Mac still on Kuvo Code 0.8.0-beta.1 that has gone away can be removed from a Rust computer's list with Remove. Such a Mac sees that computer's conversations with their project, and untitled ones as New session.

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
- The Mac migration command now carries sessions, attachments, settings, and keys from older Kuvo Code installations.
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
- Adding a Mac over SSH tells you when its older Kuvo Code data needs an update and leaves that data in place.
- Adding over SSH explains how to clear a reservation left by an older Kuvo Code after restarting the other computer.
- An SSH Add stops before copying Kuvo Code if the desktop that started it loses access during the check.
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
- Sending a message is seamless: what you send shows at once where it goes (the conversation for Send, the queue over the composer for Queue for After This Run) and stays there until the agent has it, never disappearing or jumping between the two, with no "Sending…" wait. A message you steer into a run leaves the queue at once. If your computer restarts or the connection drops while sending, Kuvo Code checks with it and finishes the send by itself, instead of saying its outcome is unknown.
- Messages waiting in a conversation's queue are no longer lost or paused when Kuvo Code's coding agents restart (an update, a restart): they go once, in order, when the agent is back.
- Kuvo uses less memory while idle. The session engine starts when needed, and the engine and the machine’s browser close after ten minutes without work.

- Warnings and errors look the same everywhere: one quiet row with a small colored icon, what happened, why, and at most one action, placed where it applies. A message that couldn’t be sent says so under it with Retry, a sign-in that ended says so inside its account row, a turn that stopped says why under it, and a computer that can’t be reached says so beside its name. Moves that failed or finished now wait under the bell in the title bar instead of a card over the window. Each notice goes away by itself once it’s resolved.
- Antigravity now runs on Google's Antigravity CLI (`agy`), installed with Google's installer and kept up to date with it, so it gets Google's newest models and fixes. Sign in with your Google account and paste the code Google's page gives you; this works from your phone or another computer too. Its Claude and GPT models show as "Claude Opus 5.5 (Antigravity)" and so on, apart from Claude Code's and Codex's own. An account you signed in to before keeps working, and asks you to sign in again to update it.
- Claude Code, Codex and Grok no longer update themselves while Kuvo Code runs them, unless you turn on Settings › Computer › "Update coding agents automatically". With it off, your computer tells you as soon as a newer version is out ("Codex 0.161.0 is available"), with Update where Kuvo Code can update it; with it on, it tells you once an agent updated itself. Each version is mentioned once.
- What you send appears immediately in the conversation or queue and stays visible until the box has it. If the connection drops or the box restarts, Kuvo retries the same send. Steered messages leave the queue as soon as you steer them.
- Long Claude Code, Codex and Grok conversations summarize earlier by default, so ongoing chats and bots spend fewer tokens replaying old context.

- A new conversation opens on a calm dotted sky that follows the time of day on your Mac: dawn, day, dusk and night, changing gently over the hours, in light and dark.
- Codex and Grok plan usage is now read by asking Codex and Grok themselves, so it keeps showing after their sign-in renews. Removing an added Codex or Grok account also signs it out.
- On Linux computers, Claude Code, Codex and Grok now use their own sign-in, the one you use in Terminal there (`~/.claude`, `~/.codex`, `~/.grok`). Your earlier Kuvo Code sign-in and its conversations move over by themselves when you update; if you were already signed in there, the earlier one stays as an added account named "Earlier sign-in".
- Slash commands are gone. Typing "/" no longer opens a list of commands, and a message starting with "/" or "!" goes to the agent as you wrote it, so a coding agent's own commands (like Claude Code's) reach it as typed. /goal, /loop, /plan, /autopilot, /review, /btw, /handoff and /compact, "!" shell commands, your own commands and Settings › Commands are removed; the side chat is in the side panel's New tab.
- The side panel's New tab lines its tiles up in two even columns.
- Sending a message is seamless: what you send shows at once where it goes (the conversation for Send, the queue over the composer for Queue for After This Run) and stays there until the agent has it, never disappearing or jumping between the two, with no "Sending…" wait. A message you steer into a run leaves the queue at once. If your computer restarts or the connection drops while sending, Kuvo Code checks with it and finishes the send by itself, instead of saying its outcome is unknown.
- With two or more accounts on Claude Code, Codex, Cursor, Grok or Antigravity, the model picker lists that agent's models once, under an Account row showing the account's name and plan. Open the row to switch accounts (with seven or more, type to filter). A new conversation runs on the account you picked. A search lists each account's matches with the account's name and plan.
- Messages waiting in a conversation's queue are no longer lost or paused when Kuvo Code's coding agents restart (an update, a restart): they go once, in order, when the agent is back.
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
- When a computer's coding agents restart, after an update say, nothing says they aren't running any more: what you ask waits a few seconds for them, and the usage rings keep their last readings. If they're really down, Settings › Accounts, the line above the message box and the rings say why in one sentence, with **Try Again** where that helps. Each computer now repairs Kuvo's own programs from the update it runs, by itself, should anything change them: a machine where an older Kuvo Code on a Mac had put back an old copy of the coding agents, which kept them from starting, gets the right ones back.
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
- Your Linux machines and other computers set up by your Mac get their Kuvo updates again. An earlier Kuvo Code app opened by mistake after you moved to Kuvo Code 1.0 no longer stops your Mac's Kuvo from updating them: it changes nothing now, so quit it and move it to the Trash.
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
- The setup and moving screens call the app Kuvo ("Moving to the new Kuvo", "Open Kuvo"); Kuvo Code now means only the earlier app you're moving from.
- The desktop rail puts Bots above Sessions (⌃1 and ⌃2). Opening a bot goes straight to its chat; Bot Settings opens from its header.
- Coding agents offer Add Another Account, with a separate sign-in; cancelling removes the unfinished account.
- On a Linux computer, Kuvo Code's own tools (starting sessions, messages, the browser and the rest) no longer all disappear from a conversation when Kuvo there can't answer one of them.
- On a Mac, the engine and what your agents run get what your login shell sets up again, as in Kuvo Code 0.7: keys and settings you export in `.zshrc` or `.zprofile` (a provider's key, `JAVA_HOME`, a proxy), and `{env:NAME}` in a server's settings; and the SSH agent macOS runs for you, so `git push` over SSH works with keys you added to it. Commands you allow to run outside the sandbox, and those using vault values, get the same.
- On a Mac set up fresh with the desktop app, the commands agents run find your own settings and sign-ins (`gh`, npm, git's), as on your other computers.
- Bots moved from Kuvo Code 0.7 remember their group chats once, kept up to date, rather than keeping an old copy beside the current one.
- When the engine on your Mac keeps stopping, Kuvo Code says when it will try again, rather than that it's starting.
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
- With the desktop app, your agents and bots have Kuvo Code's own tools again: starting sessions and making projects, writing to other agents, wake-ups and a bot's job. Before, agents and bots (new ones, and ones moved from Kuvo Code 0.7) said they didn't have them. On a Mac, agents are told plainly that the desktop app has no browser for them yet.
- Settings › **MCP Servers** is in the desktop app: each server says how it's doing (Connected, Needs sign-in, Couldn’t connect) with its error under it; **Add Server…** and **Edit…** open a form that says as you type what the name will be, whether the computer has the command's program and whether a URL is one (paste a server's setup from its README into the name and the rest fills in); and **Sign In…** shows how it's going under the server until it's done. It's the same for each of your computers, picked at the top of Settings.
- The desktop archived sidebar and Settings › Archived Sessions show the same archived sessions in the same groups and order, including archived bot sessions.
- Removing a computer, or uninstalling Kuvo Code from it, also takes Kuvo Code's app on that computer off your devices, so it no longer reaches your other computers; the confirmation says so. Uninstalling from a Linux computer also deletes that app's key there.
- Settings › **This Mac**, in the desktop app, says how Kuvo stands on a computer: that it's running, with **Restart…**; its version, with **Check Now**, or **Update Now** once a newer one is ready; and the **Let my devices connect** switch. On a Mac it also lists what macOS allows Kuvo Helper (Login Items, Screen Recording, Accessibility, Files and Folders), each with a button to the right place in System Settings, so it's where to look them up after **Not Now**. Opened for another of your computers, the same page is under that computer's name.
- The desktop app sets Kuvo up on your Mac itself the first time it opens: the welcome's first card says **Setting up…** beside this Mac, with what it's doing, then goes on to the welcome. Updating from Kuvo Code 0.7, a card of its own lists each step of the move and where it is, and picks it up where it is if you quit meanwhile; if it stops, the card says where and why, with **Try Again**. Once it's done it says **This Mac is ready**, with anything it couldn't bring along, and **Open Kuvo Code** takes you to your sessions, not through the welcome again.
- When Screen Recording or Accessibility isn't allowed for Kuvo Helper, the program your agents run under on a Mac, the desktop app asks once: **Open System Settings** opens the right list with Kuvo Helper's icon in a small window beside it, to drag in and switch on. The small window closes by itself once it's allowed, and **Not Now** is remembered on that Mac.
- Key sheets in the desktop app say Add Key, Replace Key or Add Another Key with the account’s name; account sign-ins keep Sign In to the account’s name.
- Updating from Kuvo Code 0.7 brings your work along: your sessions, projects, worktrees, bots, group chats, personalities, machines, saved sign-ins and settings move into Kuvo's new place on this Mac. The earlier Kuvo Code's own folder is left exactly as it was, nothing runs until the move has succeeded, and anything it couldn't bring is said.
- Computers, group task states and conversation summaries use display words supplied by Kuvo on each computer, shared across clients.
- A computer known only through another says which one (**Known through devbox**), Settings for a computer that can't be reached says what that means for its settings, and the empty Archived Sessions page says how to archive a session again.
- A newly set-up Mac can add computers and pair desktops through its box. **Let my devices connect** is on for fresh installs and retains a prior setting when one was saved.
- A computer’s time zone is under Settings › Clock. Git and Worktrees stay under Projects, and Archived Sessions and Storage stay under System with their own icons.
- Settings › Storage shows decimal GB and MB, like macOS, while keeping your existing storage budget unchanged.
- The desktop composer runs `!` shell commands on the conversation’s computer and shows their output. `/compact` summarizes the conversation there and shows its status in the conversation.
- **Add a Machine** works in the desktop app, under Computers: give a host from your SSH config or `user@host`, check the host's fingerprint when Kuvo Code hasn't connected to it before, and watch each step as Kuvo Code is copied there, started and added to your computers. Your computer does this itself, so it goes on with the window closed. A computer added this way also has **Set Up Again** and **Uninstall** on its page.
- Settings asks before reducing storage enough to remove older copies, and shows storage units, folder choices, Git instructions and archived-session search correctly.
- Antigravity plan limits name the Gemini, Claude and GPT, and Gemini 4 Argon pools separately, with their own available 5-hour and weekly windows.
- Settings separates **Your settings** on this device from the available settings on each reachable computer. The Settings picker changes whose settings you see without switching the workspace.
- Bots no longer have keys of their own: Edit Bot's Keys section is gone, and a bot uses the integrations of the computer it lives on, like any session. If a bot had its own key, its computer removes that key when it updates (from your Keychain on a Mac, from Kuvo Code's folder on a machine) and the bot carries on with the integration you connected there. If you haven't connected that integration on that computer, the bot tells you so when its work needs it: connect it in Settings › Integrations.
- A Work Queue item opens from any of your computers, whichever keeps it: one a computer no longer lists (an old Done one, a deleted one) is found on the computer that has it rather than reading as not found, and while a computer that may keep it is off or asleep, Kuvo says which one.
- Bots' wake-ups keep the times they had through this update: a machine keeps the time zone your Mac last gave it, and each computer otherwise goes by its own clock, as before. A time zone you pick for your computers goes to all of them, a machine you add later too (picking it in the apps comes with their new Settings). Your Mac's clock moving when you travel doesn't change your other computers. Each computer makes bots from what it keeps itself (its projects, your personalities), and a new bot starts on the model a new conversation there would.
- In a group chat, & offers the chat's own bots first, then other bots and sessions you can name there, ranked by the computer the chat is on, the same on every device.
- In Settings › Accounts, Amazon Bedrock (reached with your computer's AWS credentials or a key) says and offers **Connect** rather than Sign In (also above the composer, for a Bedrock model it can't use yet), and **Reconnect** once its credentials stop working.
- The desktop app opens **group chats** from Bots: each bot's messages under its face and name, who's talking now and what it's doing, a wrap-up's parts with Resume for one waiting on a stopped conversation, and Keep Going once a discussion pauses. Write & (or @) to name one of the chat's bots, or click its face under the field. **New Group** (the + beside Group Chats) and **Edit** change a chat's name, purpose and bots, and Delete asks first. Undo, Reply, meetings and other computers' chats aren't in the desktop app yet.
- The Work Queue files every item under one status (**Needs you**, **In review**, **In progress**, **Waiting**, **Todo**, **Backlog**, and **Done** or **Canceled** once it's closed), with a priority (Urgent, High, Normal, Low), any number of labels you and your agents make, rename, recolour and remove (none are built in), and optionally who it's for and a due day. You can add items yourself and edit their title and description, and search also finds words in descriptions and notes. Statuses and labels take the place of the categories earlier builds had (Next is Todo, Later is Backlog, Parked is Backlog with a **Parked** label, your own categories are labels).
- In Settings › Accounts, what each account says under its name and what you can do with it (Sign In, Sign In Again, Install, Disconnect, Sign Out, Remove Account) now come from the computer the account is on, in the same words on every device. Disconnect and Remove Account ask first in that computer's words, naming it. An agent's own sign-in no longer offers Remove Account, which only an account you added has; a provider you haven't signed in to says **Sign In** rather than Connect.
- The retired Mac app can no longer move Work Queue items or create, rename or remove categories. Use the desktop app’s Work Queue area or ask an agent.
- **Create Pull Request…** is offered only where one can be made: not on the branch pull requests go into, with no branch checked out, or in a repository with no `origin`. Asked for anyway in a repository with no `origin`, it says so before anything is pushed. Discarding a new or moved file you staged and then changed again says it can't be undone, as the staged version isn't kept anywhere.
- Changes you make to a bot while its machine is away are kept by your Mac's background service rather than the app, so they reach the machine once it's back, also while Kuvo Code's window is closed; a change made on the machine meanwhile isn't undone by an older one that waited.
- Discard Changes in the Changes tab leaves a new file alone if it was committed in the meantime, and says so; discarding a deletion you staged while keeping the file, or a move whose old name has a new file since, now puts what's there in the Trash before the committed file comes back.
- New sessions in every project open as conversations. The project’s terminal-command setting and terminal tabs in the main window have been removed; existing projects keep their names, folders and Run commands. Terminals remain available in the side panel.
- Antigravity's limits and conversation spend are read by your computers with the sign-ins you made in Kuvo Code, including on Linux, with the app closed. The Antigravity app's own login and history are no longer read.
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

## 0.7.2

- Edit Bot shows the model a bot really talks on: when the one picked for it belongs to an account you've signed out of, its conversation's model, rather than "Choose a Model".
- With Claude Code in Build, a plan it makes on its own for a big task no longer leaves it stuck planning: it carries on building once its plan is done.
- With Claude Code in Plan mode under Ask First, it writes its plan again; asking first about its plan file had it refused.
- A bot in a group chat talks on the model its own conversation is on when the one picked for it belongs to an account you've signed out of (Edit Bot shows no model for it then), rather than saying it needs a sign-in for a model you aren't using.
- Ask the agent for a screenshot of the page it's browsing and it shows in the conversation, not only inside its browser step.
- With Cursor, a subagent still at work when you press Stop shows as stopped in its session, rather than finished, and how full the context is no longer counts Cursor's thinking twice.
- With Codex, a file it creates or deletes shows its lines in the conversation and on its permission card, rather than +0 and the file's bare text, and a turn's token count includes every step, not only those just before its words.
- With Grok and Antigravity, what a session has cost counts each turn once, rather than adding up the agent's running total every time it reports it, and pressing Stop while it waits on a permission shows that step as stopped, not declined.

## 0.7.1

- A message to a conversation or a bot whose model you're no longer signed in to says so right away, naming the account to sign in to, and stays in the composer, rather than going unanswered without a word. In a group chat, that bot says so and the others carry on, on your Mac or on a machine.
- When a model's provider turns a message down because it isn't signed in, a bot in a group chat or a conversation says which account to sign in to again, and where, rather than the provider's own words, like "Missing required Authorization header".
- A bot's reply that names another agent with &, like &Finance, shows its face and colored name, as your own messages do, in conversations and in the cards for messages between agents.
- An agent can put a file in the conversation for you to see, like a chart it made or a PDF it found: a picture shows large, and any other file as a card that opens it in the side panel.
- In a composer, Backspace right after an agent you named with &, like &Finance, removes the whole name at once.
- A loader beside text, like a message card's "Waiting for its answer", sits in line with the words rather than below them.

## 0.7.0

- A sign-in whose page turned it down, or that the service couldn't finish, says so in words, rather than with the code the page sent back (like `access_denied`).
- A project can use a terminal instead of the chat: in Edit Project, **Terminal Instead of Chat** takes a command (`omp`, `claude`, `codex`, `opencode`, `pi`…, with any flags: `claude --continue`), with the common ones a click away, and each new session in that project opens a terminal tab in the main area running it. **New Terminal Tab** (⌃⇧`, or ⌘K) opens a plain shell there for any project. The project's terminals are listed under it in the sidebar, and its menu has **New Conversation** to start a conversation anyway. Closing a tab, or the window, ends the shell; terminal tabs aren't kept when the app quits.
- **Get beta updates** in Settings › General: turn it on to get new versions to try before they're released, through the same updates. Turned off, you keep the beta you have until the next release.
- A change to Settings › Permissions' rules made outside that page, like in the engine's settings file, applies to conversations that are already open, not only to new ones.
- In a group chat, the bot that's talking shows what it's doing under its name, like the file it's reading or the line it's thinking, so a long turn doesn't look stuck.
- A conversation no longer goes blank when a long reply comes in; it used to show nothing until you scrolled.
- The list that opens over the composer as you type /, @ or & no longer shows a dark block behind it.
- Bots in a group chat answer small talk and quick questions straight away, and look things up (files, the web, other conversations) only when what's asked needs it.
- An agent you name with & reads that conversation or writes to it only when what you ask needs it; a name that just comes up in your message stays a mention.
- In a group chat you name a bot with &, as you name agents everywhere else; @ is only for files. Replying to a bot or clicking its face writes &Name.
- A Markdown file's rendered view in Files draws Mermaid diagrams from `mermaid` code blocks, like flowcharts, Gantt charts and sequence diagrams, in light or dark, offline. A button shows a diagram's code, and one Mermaid can't read shows as code with what's wrong.
- The context ring of a Cursor session counts the last request Cursor reports, rather than all of a reply's requests added up.
- The first launch after an update that changes how your things are kept backs up your lists and settings first, then brings them up to date, while the window says Updating. Each bot's name, look and job are now also kept in its own folder, on this Mac or its machine.
- A remote machine that restarts starts Kuvo Code's engine again by itself, as your Mac last started it, with its bots' wake-ups and your integrations' keys, so it carries on without your Mac. It keeps those keys between starts (only you can read them), and a line in your crontab there does the starting; removing the machine takes it out.
- Move to Computer, in a bot's or a chat's right-click menu, moves it to this Mac or another of your machines, like one you just set up, with its conversation, memory, files and wake-ups; it carries on there. What you send it while it moves waits in the composer. What it leaves behind goes to the trash where it was, with a copy of its conversation. Bots that work in a project or with a coding agent stay where they are.
- A group chat whose bots all live on the same machine can move there with Move to Computer, and keeps talking, holding its meetings and handing out work there while your Mac is off. A chat whose bots live on different computers stays on your Mac.

## 0.6.6

- Undo in a Claude Code, Codex or other coding agent's session works right after its turn ends or after Kuvo Code opens again; for a moment it said "Stop the agent first" while nothing was working.
- Text on the window's cards (conversations, the side panel, Settings) is crisp in light mode: it was drawn see-through over the window's glass, which turned black a washed-out gray. The sidebar keeps the glass look.
- Buttons and menus in Settings are readable again: 0.6.5 drew them pale behind white labels. Text areas in Settings (commit instructions, an agent's instructions) are the group itself, without a box inside it.
- Settings › Accounts uses the same quiet gray groups as the other pages, rather than a yellowish one.

## 0.6.5

- Settings › Permissions says what Default comes to, like "Default (Allow)" or "Default (Ask First)", and an agent's own permissions show what Settings › Permissions has for it.
- Settings reads more easily: brighter descriptions, the first sentence of each skill (all of it on hover) and a search field for skills, one-line fields you can see, a site count on Website Data, "Add Another" for a second account, "Added" beside integrations that need nothing, and MCP Servers sends you to Integrations for servers kept there. The sidebar scrolls to the page that's open.
- Settings fits a narrow window: a row's control goes under its title rather than squeezing it, and no page pushes the sidebar out of the window.
- The space around the cards moves the window, at the top, sides and bottom, and a double-click there does what a title bar's does. Settings' sidebar can be resized, like the sessions' sidebar, and keeps the same width.
- The tab bar is off when you start: the window's cards reach the top, and you switch sessions in the sidebar or with ⌘K. Turn it on in View › Show Tab Bar or Settings › General. Without it, Settings shows one page at a time.
- Settings has a cleaner look: a wider column, even spacing between sections, quieter groups with separators, text fields you can see, and shorter descriptions (the details are in tooltips). Its sidebar is grouped as Application, Models & Providers, Agents & Tools, Projects, Side Panel, and Privacy & Data.
- Settings › Storage counts the coding agents Kuvo Code installed, under a kind of their own, and your bots' and chats' folders: its total left them out, often the biggest part.
- A session on a machine keeps its Claude Code or Codex model while the machine's coding agents start, after it connects or reconnects, rather than a new one starting on another model or an open one saying to choose one.
- A bot whose memory writes its job in the heading ("## Job: Keeps CI green") shows that job under its name and knows it; with nothing written under such a heading, it asked you for its job again.
- A group chat open in the window while you're in another app no longer marks itself read, which took away the notifications of what was said; it waits for you, as a session does.
- A session you switch to a coding agent's model keeps its side panel: its pages, terminals and files go with it to the new session, and its agent goes on in the page it was using, rather than staying behind the archived one.
- With two sessions side by side, Add to Message and Add Screenshot to Message from the panel go to the session you're working in, the one beside once you've clicked into it, rather than the other; the panel stays that session's.
- A group chat's panel browser doesn't offer Add Screenshot to Message, which did nothing there: a group chat's messages are words only.
- The number on the Dock counts a session once while its subagents ask you something, rather than once for each subagent.
- While the coding agents start, the composer's chip shows the session's Claude Code or Codex model as it is, rather than the engine's default as if that were the one in use.
- A file's path typed in the panel browser's address field ("/Users/you/site/index.html", "~/report.html") opens the file; it went to a web address made of the path.
- Setting up the coding agents no longer leaves a few hundred megabytes of downloads behind on your Mac (on first launch, a build of Claude's that isn't used); what an earlier version kept goes the next time Kuvo Code starts.
- Settings › Commands lists Claude Code's commands kept in folders of ~/.claude/commands too (/frontend:component there comes over as frontend-component); only those at its top showed.
- Selecting in a conversation works as one selection again: it stays when you let go, whichever way you drag, looks the same in every reply and step it takes in, and Add to Chat and Copy show over it, for a double-clicked word or a triple-clicked paragraph too.
- In a session that asks before reading files outside its folder, the agent's browser no longer attaches such a file to a website's upload without asking first, on this Mac and on machines; it said so for opening one, but uploads went through.
- The context ring of a Claude Code session counts against the window Claude Code gives the model on your plan, 1M tokens for Opus 5.5, rather than 200K for every model it didn't call 1M, which showed a long session full ("218K / 200K") with most of its room left.
- The context ring of a Grok or Antigravity session counts against the window the agent says its model has, once it has answered, rather than 256K for every Grok model and 1M for every Antigravity one.
- The context ring of a model whose provider takes less than its whole window in one request (OpenAI's GPT-5 models take 272K of 400K, and most of GitHub Copilot's take less too) counts against what it takes: the conversation was summarized while the ring still showed room left.

## 0.6.4

- A message you'd sent for the agent's next step that was still waiting when Kuvo Code quit shows under Paused when you open the session again, first in line, and Resume sends it. It showed as sending for ever, and Resume went past it to the queue.
- When Grok looks through its tools for one, the step reads "Looked for a tool" with what it looked for, rather than its words run together as a tool's name.
- Clearing the panel browser's history no longer leaves the icon of a site you'd just visited behind, kept if it was still loading as you cleared.
- A machine you reach at two addresses, like its name on your local network and over Tailscale, is one machine. Adding it again at its other address, or having added both before, makes the second one of the first's addresses, rather than a second machine that set everything up again, listed every session twice, and on removal would have signed out and stopped what the first still used. Kuvo Code uses whichever address answers. Right-click it in Settings › Machines to stop using an address, or, when one of the two can't be reached to tell, to say they're the same computer.
- Signing in on a machine's browser (to connect an integration, or when an agent asks) no longer freezes when a site asks for a passkey: the site, or a frame of another site in its page like a sign-in button, hears there's none here and offers its other ways, such as "Try another way". Chrome's passkey prompt, which the live view couldn't show, held the page still. The panel's browser on your Mac refuses passkeys the same way, however a site asks.
- Modes, permission rules and other settings you change reach your connected machines too, not only the next time they connect: a machine's engine starts over with them once nothing is running there. A mode you added showed up only on this Mac.
- Undoing a message that waited in the queue, then sending, keeps the agent's reply from before it for good; in 0.6.3 it still went a moment later, as the engine confirmed the undo.
- Searching the sidebar for words like "read" or "asked" no longer lists nearly every session: Kuvo Code's own wording for the agent's steps ("Read …", "Asked you a question") isn't searched, only what a step worked on, like its file or command.
- Removing a machine closes the tabs of its bots, which stayed open waiting for it.
- A session shows working when Kuvo Code opens while a subagent of one of its subagents is still at work, not only one of its own.
- Starting a bot from a shared one whose job and details are on the same line keeps the details in its first message; only the job's own sentence is left out, as it's said first.
- A session archived with Kuvo Code 0.6.2 or earlier gets its wake-ups back when you bring it back; they stayed paused, as if you'd paused them.
- Redo after typing between two undos keeps what you typed and nothing else: the message the first undo put in the composer, which Redo brings back to the conversation, no longer stays there to be sent twice.
- Sessions and bots on Cursor have Kuvo Code's own tools (send_message, the panel's browser, show_in_panel), and a message Grok sends another session shows what it said and to whom. 0.6.3 said so, but its copy of the coding agents' bridge was built before these fixes.

## 0.6.3

- Switching an MCP server between running on this Mac and on the web no longer writes a half-typed environment variable or header into the other kind.
- An MCP server's command keeps a backslash inside double quotes, as a shell does ("a\.b" stays a\.b).
- Signing in on a machine that can't be reached says so, rather than that something on your Mac is using the sign-in's port.
- A machine whose engine another Mac of yours started is used with that Mac's accounts, as it says; this Mac's keys no longer go into it (where they'd stay after you removed the machine).
- Removing a connected machine signs its coding agents out there too, as it said it would; their sign-ins stayed when the machine was connected.
- Connecting to a machine after an update of Kuvo Code no longer stops a session still working there to update its engine; the update waits until nothing runs.
- A new password typed in a sign-in card for a saved account is saved in its place; agents allowed to sign in on their own kept using the old one. Allowing them with a password filled in from Passwords asks for Touch ID, as it should.
- Turning notifications on in System Settings after saying no works without restarting Kuvo Code.
- A message Grok sends another session shows what it said and to whom, and opens; it showed only "To another agent" and couldn't be opened. Grok's use of Kuvo Code's other tools (the panel, its browser) shows what it asked for too.
- A summary of the conversation that failed says so ("Couldn't summarize the conversation"); it read "Summarized the conversation to save space", and could turn an earlier summary into a failed one.
- A project folder that a git repository around it ignores (such as one under a dotfiles repository at your home folder) lists its files in the panel and for @ mentions; the list was empty.
- Opening a bot whose machine isn't connected shows that it's waiting for the machine, with Connect Now, under the bot's name. A bot on a machine whose sessions hadn't been listed on this Mac yet showed the welcome screen.
- Sessions and bots running on Cursor have Kuvo Code's own tools, as the other coding agents do: they can answer another session with send_message, use the panel's browser and show things in the panel. A bot on Cursor asked by another session went looking for send_message in your files.
- Archiving a session the engine couldn't archive just then leaves it where it was, with its wake-ups running; it looked archived, came back on its own later, and its wake-ups stayed held.
- A session moved to a coding agent's model takes its wake-ups and watches along; they stayed with the old session in Archived, held there.
- A wake-up an agent sets after its session was archived waits until you bring the session back, as the ones it had already do.
- Redo after undoing twice keeps what you typed in the composer between the two undos; it used to put the composer back as it was before the first undo, and what you'd typed was lost.
- In the Changes tab, files whose names have quotes, a backslash or a tab in them, or a folder named like "Plan b", are listed by their real paths, and Discard and Stage work on them. Some were listed under another file's name, and Discard could act on that file instead.
- Discarding a deleted file whose folder has since been replaced by a file of the same name moves that file to the Trash. It used to be deleted for good.
- Unstage works in a repository with no commits yet; it said git couldn't restore the file.
- In the Changes tab of a folder that isn't a git repository, or of a project on a machine, a file the agent edited more than once no longer shows lines like "--- a/notes.md" among its changes, and its counts match what it shows.
- When merging a worktree back would conflict, the files are named as they are; a name with accented letters or quotes showed as escaped codes ("caf\303\251.txt").
- Searching the sidebar for words like "you" or "agent" no longer lists every session under In Conversations; it finds only conversations where they were said.
- Switching to another session in the same folder with the Changes tab open shows that session's changes under This Session (and outside git); within a few seconds it went back to showing the first session's. A comment half written on a line stays with the session it was written in.
- Undoing a message that waited in the queue, then sending, no longer takes away the agent's reply from before it (until the conversation was read again); only the message and what came after it go.
- The Now button on a session's wake-up sends it once: clicked again while it was on its way, the agent got it twice.
- Wake-ups you paused stay paused when you archive the session and bring it back; bringing it back resumed them.
- A bot imported from a .kuvobot file says its job once in its first message; the job's line was there twice.
- A session whose subagent was still working when Kuvo Code opened (or a machine reconnected), one sent off in the background, shows as working in the sidebar, its tab and its bot; it showed as done.
- A bot on a machine that runs with a coding agent gets its wake-ups and watches while your Mac is off; they were sent to the engine, which doesn't have its conversation, and never arrived.
## 0.6.2

- A worktree's branch named after a title in another language keeps its letters ("Giriş düzeltmesi" is giris-duzeltmesi, not giri-dzeltmesi).
- A model or mode changed elsewhere (a bot's editor, your phone, another Mac) shows in a conversation you have open, and picking the one before works again.
- Try Again sends a message's files again when they were sent inline (to a machine, or from your phone); they used to be dropped.
- A session deleted while it worked no longer counts as working, which kept the Mac awake, and its notifications go with it.
- A message for a coding agent on a machine that couldn't go as the machine connected (its agents still starting) goes within a minute, rather than at the machine's next connection.
- Editing a bot while a personality it used was changed or removed no longer undoes your edit.
- A bot's job keeps all of its section in its memory, its own sub-headings and code included; it used to stop at the first line starting with #. A job written in Edit Bot by an older version is no longer lost when the bot's memory has an empty Job heading.
- In a group chat, a bot's message that only starts with "Pass" ("Pass rate is 98% on main.") is no longer taken as passing its turn and left out.
- Closing the window with a machine's conversation in view no longer leaves two start tabs in its panel.
- A message with comments on the changes that didn't go, or was on its way when Kuvo Code quit, comes back to its composer with its comments.
- Notifications hide AWS access key IDs (AKIA…) too, and no longer hide names that only start like a key (npm_config_…), which also took their answer buttons away.

## 0.6.1

- Requests to a model whose sign-in ran out and couldn't be renewed (shown only as "Request failed: 400") now say so, with Sign In Again, and Accounts and the sidebar mark that account.
- Sign-ins that renew themselves with a new token each time (an older ChatGPT sign-in, GitLab Duo) are no longer copied to your machines, where two copies ended the sign-in everywhere; each machine signs in to its plans on its own, in Accounts with the machine picked. Copies made before are taken off the machines. API keys and GitHub Copilot still go to all of them.

## 0.6.0

- With Find open, Esc closes it first; press Esc again to stop the agent.
- Get Skills lists each skill of a repository once, not again for copies it keeps for other tools.
- With a coding agent, a message you send again after undoing one no longer vanishes from the conversation.
- Find marks every place it finds, also while a reply is being written, and the conversation's first message no longer sits under its bar.
- Esc stops the agent even when the composer doesn't have the keyboard.
- Coding agents keep to Settings › Permissions' "Work outside the project": with Ask First they ask before reading or changing files outside it, and Don't Allow there holds for them. Answering Always to Codex, Grok or Antigravity is kept by Kuvo Code for the conversation, so your rules still hold for what comes after. If Antigravity can't be set to ask first, its turn stops instead of going on without asking.
- Sign-in pages that ask for a passkey no longer get stuck in the browser, on your Mac or a machine: passkeys can't be used there yet, so the site offers its other ways, like your password.
- The usage item in the menu bar is compact (Bars) by default; a style you picked stays.
- The green button now makes the window fill the screen, keeping its look, instead of going full screen, where the title bar showed as a gray band. Tabs in the title bar no longer flicker while you make the window narrower.
- Find in a conversation goes straight to each place, in the middle of the view, instead of jumping back and forth.
- Expanding a big search's output with context lines no longer freezes the window for a few seconds.
- The coding agents (Claude Code, Codex, Cursor, Grok, Antigravity) can use the skills in Settings › Skills, including ones you add there or from other folders and catalogs, except the ones you switch off. On a machine, they get that machine's skills.
- In dark mode, the sidebar stays dark and easy to read when a bright window is behind Kuvo Code.
- Settings › Skills no longer shows the folder each skill is in; hover over one to see it.
- Settings › Accounts splits Coding Agents from Plans. A menu next to Coding Agents picks This Mac or one of your machines, to see that machine's agents and sign in to each there (each machine signs in on its own); plans and API keys stay as they are, since your machines get them too. A conversation on a machine that needs a sign-in says which machine, with Sign In on it. Signing in on a machine says it's installing the agent there first.
- With Ask First, Grok and Antigravity ask before using Kuvo Code's tools that should ask, and before anything else they ask about that Kuvo Code can't tell the kind of.
- In Ask First, an agent's watch asks you first with its check written out, also in older sessions and with the coding agents; a wake-up a coding agent's session set on a machine is no longer lost.
- The coding agents work on your machines too: Claude Code, Codex, Cursor, Grok and Antigravity can run sessions, chats, bots and group chat seats in a machine's projects. Sign in to each on the machine in Settings › Accounts, with the machine picked next to Coding Agents; the sign-in finishes in your Mac's browser.
- Antigravity's "usage limit reached" answer counts as its limit, with the reset time it gives.
- An account at its usage limit or whose sign-in ended is marked in Settings › Accounts and on the accounts row at the bottom of the sidebar.
- Antigravity renews its own sign-in when its access runs out partway through a task and carries on, instead of asking you to sign in again.
- Wake-ups are set with Kuvo Code's own tools now, for sessions and bots alike: in Ask First, a command that only looked like a wake-up can no longer write a file without asking; a subagent's wake-up wakes the conversation that started it; one for a conversation that's gone is put away rather than tried for ever; and an agent's tab stays while its conversation works or waits for you.
- A browser tab an agent opened that you never looked at closes itself an hour after an agent last used it, on your Mac and on a machine, so sessions and bots browsing out of sight don't pile up pages that stay loaded; one you looked at stays. Settings › Panel can turn this off.
- The usage item in the menu bar shows the plans of the coding agents you're signed in to (Claude Code, Codex, Grok, Cursor, Antigravity), instead of asking you to connect an account.
- A long message in the composer, like a big paste, scrolls with the trackpad or mouse wheel.
- Changes shows a huge or minified new file as too big to show instead of slowing the panel down, and This Session lists every edit an agent made on a machine after writing a file.
- A subagent's messages to other agents, and sessions it starts, go as its conversation's, with its approval: Ask First holds for them too. Waiting for an agent's answer stops when you stop the session, and the answer is what it said to the message.
- A bot's open tab stays open when its conversation moves to a coding agent, and models from your coding agents no longer show as unavailable for a moment after launch.
- Dragging a selection past the top or bottom of a conversation selects as it scrolls, instead of jumping to the first or last message.
- In group chats, a bot named in another bot's reply keeps its color.
- Sessions and chats can wake themselves up, as bots do: ask the agent to check back in 20 minutes or to tell you when a build finishes, and it comes back in the same conversation, even while you're away (on a machine, with your Mac off). A bar over the composer shows when, with Now and Cancel.
- Removing an integration also takes back the keys bots had of their own for it.
- Notifications keep their buttons for commit hashes in image tags, release names and checksums, and hide keys written as ENV['…'] =, := or =>, and names like SECRET_KEY_BASE.
- Settings › MCP Servers no longer lists integrations, which have their own page; Permissions keeps a pattern you typed when you change its rule's kind or effect.
- A worktree's branch prefix with a stray space or character no longer stops worktree sessions from starting.
- Mentions stand out in your messages everywhere: files you name with @ (a click opens them in the panel) and bots or sessions you name with &, in sent, sending and waiting messages, and in bots' messages in group chats. A bot you name shows with its face and a session with a conversation mark, in place of the &, already as you type it, and the pointer turns to a hand over them.
- Type & in any message, a group chat's too, to name one of your bots or sessions, like &Mira: the agent knows which one you mean, and the name shows in bold (a bot's in its color) and opens that conversation. Agents can now read each other's conversations, not only write to each other.
- Settings › Permissions › Always Allowed lists approvals you saved in sessions on your machines too, and removes them there.
- Notifications hide a hex value after any name that isn't a hash's (AESKey, SECRETKEY, SIGNATURE…), and show commit hashes, checksums and cache keys.
- A permission card for a huge new file shows its first 400 lines with Show All, instead of holding the window up.
- A new skill can't overwrite one already there, a Claude Code command named like one of the engine's comes over with -claude, and New Agent and New Command say when the settings file can't be changed rather than losing what you write.
- Canceling Add a Machine while it connects no longer adds the machine (and copies your accounts to it) a moment later.
- Notifications hide keys given with flags like --apiKey or --db_password again.
- A permission card shows each file's changes in full, and deleting a bot can't close an editor you opened meanwhile.
- A permission card shows everything Allow allows: every file's changes and the whole command, scrolling when long.
- A bot's conversation found by searching has the bot's menu, so it can't be deleted or archived away from its bot by mistake.
- Notifications hide a hex key after any key's name again (except a cache key's), and show flags like --password-stdin or --secret-id with their buttons.
- The bar of background commands shows the latest of a progress line that redraws itself, instead of "Nothing printed yet."
- A reply you stopped has Copy and Reply under it too.
- When this Mac's engine stops for good, its sessions' pending questions and background commands go too; messages agents send at once count toward their limit together.
- Notifications hide keys given with flags like --private-key or --client-secret, and Authorization: Token token="…".
- Moving Kuvo Code to Applications keeps the copy there until the new one is in place, and Settings' preview tab stays the same tab after a relaunch.
- Bots on this Mac can use any model, the coding agents' included; picking one for an existing bot carries its conversation over, as for a session. Blocks catch more commands hidden in a command line, and ask about a line they can't read through. Undo puts back a file the agent moved or copied, and keeps files your ignore rules left out.
- Notifications hide a hex key after a key's or secret's name however it's written (quoted, in YAML or JSON), and show checksums and cache keys.
- When this Mac's engine stops for good, its sessions no longer show as working or keep the Mac awake.
- Cursor sessions work when they don't approve everything, instead of failing with "sandboxing is not supported in this environment". You can pick thinking effort for every Cursor and Grok model that has it. When your settings (a mode, the session's agent, Permissions) don't allow a tool, Grok and Antigravity carry on without it instead of stopping the turn.
- Kuvo Code no longer crashes when it shows a conversation in which drawing a widget failed; the failed step shows instead.
- Notifications hide a hex key after a name again (like ENCRYPTION_KEY=…), and show short --key values, like sort --key 2,3.
- Colored search output highlights patterns with | or ) in them, and skips searches that could slow the conversation down.
- Chrome DevTools from the MCP catalog runs a fixed version (a newer one you set stays), only on this Mac, with a browser profile of its own that goes when it closes, no update checks and no usage statistics sent to Google, so it leaves nothing in your home folder; files it saves land in the project.
- Waiting for another agent's answer finds it also on a machine whose clock differs from your Mac's.
- Blocks in Settings › Permissions catch more of what a command line hides from them in sessions with coding agents (`sudo -n`, `/bin/rm`, `"rm"`, `eval`, `xargs`, `find -exec` and others). When a coding agent carries on by itself twice in a row, both show, and a message you sent meanwhile still goes.
- A widget or Show in Panel from Antigravity works as it happens, not only after the conversation is opened again.
- Coding agents: Antigravity's subagents no longer show up again with each turn, and an image it makes is never mixed up with one you attached. Codex's agents in the background keep working after the turn, and what they ask stays yours to answer. Stop reaches a subagent that works in the background. A widget or panel tool an agent calls first thing works. Sessions on Antigravity, Cursor or Grok get a real title, written by another coding agent you're signed in to. Undo keeps a file you already had when ignore rules outside the session's folder changed.
- A session with a coding agent that can't write titles (Antigravity) gets one from your default model, instead of the start of your first message, when that model can write one.
- A session an agent starts on its own asks first when the agent's session does, and its answer is found reliably also on a machine whose clock differs.
- Discard leaves a submodule's folder alone again; Merge and Pull Request count the new files the Changes panel lists; and This Session shows a file the agent wrote and then edited once.
- Notifications hide a number after a password or Authorization again, show commit hashes in commands, and stay quick on very long text.
- Bring Over copies files opencode's settings name into Kuvo Code's own folder (so they keep working, also on machines), brings API keys and skills even when opencode's settings can't be read, and brings a server named like one of your integrations under a name of its own.
- The New Project popup keeps what you typed when a shortcut or a notification would open something else, and a file Kuvo Code sets aside because it couldn't read it no longer replaces one set aside before.
- Shift-Return or Option-Return in your answer to a quote starts a new line instead of sending, and an image an agent made shows large also with Each Step and in group chats.
- Antigravity's file reads show as done once they're done (with what was read), instead of "Reading…" until its turn ends. Undo never takes back edits you made while Kuvo Code was closed, and a coding agent carrying on by itself while you undo no longer makes the undo final.
- A command's output in the conversation is colored as a terminal shows it: a search's files, line numbers and what it found, a diff's added and removed lines, and errors and warnings.
- Discarding in Changes moves a folder that took a file's place (a repository cloned there, or new files) to the Trash before the file comes back, instead of git deleting it for good; and a changed file too big to show says so instead of looking unchanged.
- Merge and Pull Request no longer ask you to commit files git is set to hide; removing a worktree still counts them.
- Notifications hide more kinds of keys (DigitalOcean, Supabase, Pulumi, Groq, xAI, Hugging Face and others, and a token in an address), and show migration file names, temporary folders, `docker -u` and `mysql -P` in full.
- Bring Over keeps opencode's `{env:…}` and `{file:…}` references as written instead of empty values or a file's contents, says when it can't read opencode's settings, and brings an MCP server that shares a name with one of Kuvo Code's integrations under a name of its own.
- @ mentions and the file filter list the right paths in a project outside git that's in a linked folder, like `/tmp` or a cloud drive.
- New Project and Edit Project open in a popup over the window again, instead of taking the place of the conversation.
- Dragging or clicking around in a widget no longer shows Add to Chat and Copy as if you'd selected text; selecting a widget's text still does.
- Discarding a new file in Changes that was staged and then edited again no longer leaves it to be committed; discarding a moved file puts the old one back also in Unstaged; a file that became a link comes back as it was; and the dialog says when a folder with its own repository goes to the Trash.
- Removing a worktree asks first when it has new files, also when git is set to hide them.
- Notifications show paths and names like `web3Provider` in full again, and one that hides something as dots has no answer buttons.
- Review comments stay for your next message when Kuvo Code writes one for you (Build after Plan, Ask the Agent to Fix It), and branching from a message brings its comments along.
- Review comments you haven't sent stay with the session when you close its tab or quit, and go when it's deleted.
- In Changes, Stage, Unstage and Discard act on just that file, even when its name looks like a pattern (`app/[slug]/page.tsx`); discarding a new file only noted with `git add -N` moves it to the Trash instead of emptying it.
- A bot on a machine saves a long memory too, and a command a machine can't decode fails rather than reporting success.
- Notifications hide more kinds of keys (Stripe, webhook secrets, Slack hooks) and no longer hide long branch, package or test names.
- In split view, the panel stays the session's beside while the expanded panel covers it.
- Machines whose login shell is fish (or another that isn't like sh) work: a backslash in a file name, a bot's memory or a wake-up note no longer breaks the commands Kuvo Code runs there.
- Answering from a notification (Allow, Reply, a question's choices) needs your Mac unlocked; a notification that can't show everything a request covers has no Allow button; and what looks like a password, token or key in a notification shows as dots.
- Removing a provider you set up in Accounts also removes its key, here and on your machines.
- In split view, Run, New Terminal, Open Quickly and Edit Project go to the session you're working in, as Stop does.
- Editing a queued message no longer loses it when the engine is slow to answer; Undo twice, then Redo, leaves the composer as it was; messages that couldn't be sent come back in the order you wrote them; and a model the engine won't switch to doesn't stay picked.
- A message you send just as you press Stop waits in the queue rather than starting the agent again, and one sent for the next step of a run that then fails waits there too, where you see it.
- A conversation on a machine you read while it was away stays read when the machine is back, and a session deleted from another Mac or your phone closes its tabs in the panel.
- In a group chat, a bot's report on its part is what it did for that part, all of it, even when another agent wrote to it meanwhile.
- In a group chat: a message you send while the lead hands out the work keeps the parts from starting on their own, and Stop stops the lead too; a part's report is only what the bot did for it; a part whose message you took back ends rather than working forever; @Sam no longer calls Samantha; a meeting missed while Kuvo Code was closed isn't followed by the next minutes later, and one due at launch waits a moment for bots on machines; and a bot taken out of a chat forgets it.
- Anonymous usage no longer includes a short hash tied to your Codex or Claude account when the menu bar follows one: only which tool.
- On a machine, only you can open Kuvo Code's folder (`~/.kuvo-code`): where home folders are open to others there, other users could read your conversations, bots' memory and settings in it.
- A message from an agent on a machine names its sender only when that agent is on the machine, and messages from a machine are limited as one sender's: one past the limit goes a while later rather than being lost.
- A file saved to your Mac from a machine's browser is marked as downloaded, so macOS checks it before it opens, as it does any download.
- On a machine, the engine's password no longer appears on a command line while a bot's wake-up is sent (another user there could read it), nor in the environment of a watch's check.
- A page the agent saves as a PDF leaves out what you filled in (a password, a code), as its screenshots do, in the browser on your Mac and on a machine.
- Saved passwords are offered and filled in only over https, where they were saved: a sign-in page over plain http (which can be read on the way) gets no saved password, from you or the agent, on your Mac or in a machine's browser.
- A widget in the conversation sends a message as you only when you click in it, and opens a web address in your browser only from your click: a widget's script could do either on its own.
- Under Ask First, and in a group chat, the agent's browser opens files in the conversation's folder (and temporary ones) only: a file elsewhere on your Mac or the machine, which a command would have asked about, isn't opened without your say, nor read when a link, a redirect or going back leads there (on a machine, a page's pictures and frames from elsewhere don't load either). A tab you opened on such a file stays as it is, and the agent goes on in a new tab.
- On a machine, an agent no longer switches to or closes a browser tab another conversation's agent is using, as on your Mac.
- A page in the panel that isn't on screen (a bot's, say) can no longer open the file picker over the app, where you couldn't tell which page asked.
- On a machine, a page you took over stays yours while your Mac sleeps, its connection drops for a moment or you look at another conversation: the agent doesn't go on in it until you hand it back, or you remove the machine or quit. Another Mac's hand-back no longer ends yours.
- A machine's browser saves a download with a long name in Japanese, Chinese or another such script under its name, and clears downloads after a week while it keeps running too.
- On a machine, a link the agent clicks that opens a new window (a sign-in window, say) is where it goes on, as on your Mac, rather than back on the page that opened it.
- After your Mac wakes, a machine's browser view comes back right away, rather than once its old connection times out.
- Letting agents sign in to a site on their own is for the account you allowed it with, and ends when you delete that password: one saved later isn't used without asking.
- The browser offers to save a password on https pages only, where it fills them in, in the toolbar and in the agent's sign-in card; on http://localhost it offered to save one it could never fill.
- A bot can no longer schedule a wake-up that repeats more than a year apart: one far longer made Kuvo Code quit as it opened, again each time, after sending it.
- A repeating wake-up isn't queued again while the last one still waits (the bot busy, or waiting on you), so a bot doesn't come back to a pile of them.
- Weekday wake-ups and meetings are Monday to Friday wherever you are; in a few places they followed the local weekend.
- A wake-up time written with its time zone (06:00Z, 09:00+03:00) is that moment on your Mac too, not that hour in your own time zone.
- On a machine, a bot's watches no longer hold up its wake-ups, a wake-up isn't sent twice when the engine starts over, wake-ups reach the engine on a machine set up with a web proxy, its times are right on a machine without time zone files, and a repeat like 08m is refused rather than stopping that wake-up for good.
- Removing a machine that can't be reached signs out of your accounts there, stops its engine and deletes integrations' sign-ins the next time it can be, as do deleting one of its bots and removing an integration: before, its bots kept waking on your accounts.
- Removing a machine while it's still connecting stops the connection there and then, rather than letting it finish and copy your accounts over; and a machine whose engine another Mac started is left running for that Mac.
- Outlook's sign-in now carries between your Mac and machines (its key went missing, so a copied one couldn't be opened), and integrations' servers run apart from your project, without its .env, npm or Bun settings, and without the engine's password.
- In Settings › Permissions, a rule you were typing in no longer takes the place of a choice you made above it before leaving the field.
- **Wake Up Now** says so when a one-off wake-up couldn't be taken off the schedule (it would come at its time too), and on a machine it doesn't send a shortened note when the whole one can't be read.
- Picking another model while the agent has just asked you something no longer stops it and loses the question.
- While the agent thinks or writes at length, the line under the conversation keeps saying it's working, rather than "Waiting for the model to answer" after 20 seconds; and on a machine whose clock differs from your Mac's, its times are right.
- The coding agents you use in Kuvo Code, and the commands they run, no longer see the password of Kuvo Code's agents bridge in their environment, where a command that printed it showed it to the model.
- On a machine whose clock is behind your Mac's, a reply being written no longer says "Waiting for the model to answer" the whole time it streams in.
- Picking another model just as the agent finishes no longer starts it working again on a task that was done: the run is handed to the new model only if it was still going.
- A conversation no longer opens with "Something went wrong: cancelled" over the composer: when Kuvo Code started its engine over while reading a conversation (or a request was called off for another reason), that showed as an error.
- After **Build It** leaves Plan mode, the conversation no longer shows "Plan mode: it explores and plans" under the "Build mode" line.
- The bar over the composer for commands left running in the background no longer flashes for every command the agent runs, nor adds and drops quick ones from its list while a long one runs: a command shows there once it has run for a couple of seconds.
- Bring the coding agent you already pay for: Claude Code, Codex, Cursor, Grok and Antigravity, signed in as you, under **Subscriptions** at the top of Settings › Accounts. Pick one of their models for a new session, and that agent does the work, on this Mac, with its replies, edits, permissions and questions in the conversation like any session's.
- Keep up with subagents while they work: a bar over the composer lists the ones at work, with the step each is on, **Open** and **Stop**. **Open** (on its row in the conversation too) shows a subagent in a tab of the side panel, with everything it does as it does it and a composer of its own: tell it something while it works, give it another model, or stop it.
- Making an agent in Settings › Agents is one page now: name it (it keeps the name as you write it), describe it, give it instructions and choose what it may do, then **Create Agent**. **What It May Do** has a plain choice for each kind of action, like Don't Allow for editing files, and **Add Rule** adds as many rules as you like; a rule without a pattern, or one for all commands, says so instead of vanishing.
- Buttons and other controls no longer show the text pointer, in the conversation, the side panel or Settings: conversations kept out of sight still set it over what you pointed at. Controls without a border show the pointing hand.
- More than one account with a coding agent (work and personal, say): **Add Account** under it in Accounts. Each signs in on its own and shows in the model picker as its own.
- **Subscriptions** in Accounts has the coding agents and the plans you sign in to (GitHub Copilot, GitLab Duo, Poe, OpenCode) together: what you're signed in to with your accounts side by side, the rest as tiles to click.
- The model picker goes by provider: a rail down its side with your starred models, each coding agent account and each provider, a search across all of them, ⌘1–⌘9 for the rows in view, and older models folded under the newest of each kind. Star a model to keep it at the top.
- Your commands from Settings › Commands, and those written as files in a project's `.opencode/command` folder, work in sessions with a coding agent, with `$ARGUMENTS`, `$1`, `$2`… filled in as on the engine.
- Claude Code and Codex take a message you send while they work at their next step, and a text file you attach for a coding agent goes in the message, as with the engine's models.
- A subagent's permission card or question no longer disappears from its conversation when the conversation is read again, or when the subagent was already at work as Kuvo Code started.
- Undo From Here and Redo work in sessions with a coding agent too: the conversation and the files go back, as with the engine's models.
- A subagent Claude Code sends off to work in the background goes on after its turn, in its own session, where its work shows as it happens, and it can ask you for permission there.
- What the coding agents do shows in full: pictures their tools bring back, the work of Cursor's and Grok's subagents, Cursor's command output as it runs, Codex's and Claude Code's warnings, hooks, retries and summaries, forms their tools ask you to fill in, and turns Grok starts on its own. Anything an agent sends that Kuvo Code doesn't know yet still shows its words.
- Images Antigravity and Codex make show in the conversation, Antigravity's widgets draw there as other agents' do, and pictures Codex's tools bring back (a page's screenshot) show with their step.
- Commands Claude Code leaves running in the background show in the bar over the composer, with their output and **Stop**; when one ends and Claude Code carries on by itself, the conversation shows it, as with the engine's models.
- Sessions with Claude Code or Codex are titled by their model (or the one you picked for titles in Settings › Agents), and **Suggest a Message** and **Create Pull Request** have the session's model write, as in other sessions. With Cursor, Grok or Antigravity, your default model writes them.
- Run a command yourself with ! in a session with a coding agent; the agent gets it and its output with your next message.
- Claude Code, Codex, Grok and Antigravity can use the side panel's browser, show you files in the panel and message your other agents, as the engine's models do.
- An agent of yours from Settings › Agents works in sessions with a coding agent too, and Codex's to-do list and This Session's changes show there as in any session.
- In sessions with a coding agent, Settings › Permissions' Blocks hold as they do on the engine, and reading a .env file asks first.
- Subagents of Claude Code, Codex and Antigravity show in the bar over the composer, and **Open** shows what each does in the side panel, as the engine's do; you steer or stop them in the conversation that started them. Codex's and Antigravity's keep going after the agent's turn when it doesn't wait for them.
- A session on an engine model can move to a coding agent: pick one of their models, and the conversation carries on in a session of theirs, in the same tab and with the messages you'd queued, and the old one is archived.
- A session with a coding agent can move to another model, another agent's or a provider's: the new one gets the conversation so far and carries on.
- The refresh button in Accounts checks your coding agents again, and so does coming back to the app: one you installed or signed in to in Terminal shows without restarting.
- An agent whose own program is out of date (an old Claude Code lists old Claude models) says so in Accounts, with an **Update** button that updates it the way you installed it: Homebrew, npm or the agent's own updater. Its new models show once it's done, without restarting, and sessions use the new version from their next message. The model picker points there too.
- Antigravity's **Sign In** shows its download, then opens Google's page when it's ready, rather than seeming to do nothing.
- A ChatGPT or SuperGrok plan signs in once, through Codex or Grok under Subscriptions; Accounts no longer offers a second way to the same plan. One you connected before keeps working.
- Markdown files in the side panel open at once, even long ones: they're drawn the way replies are. A link to another of the project's files opens it in the panel.
- A conversation that comes into view (a bot's, opening it from the sidebar, switching tabs, hiding or showing the sidebar) shows its messages straight away, rather than only once you scroll.
- Replies being written, code especially, cost less to draw with each few words.
- Window › Fill, Center and Move & Resize work again, and so do their keys: since 0.5.20 they were greyed out.
- Find marks its matches in replies already on screen, and the marks go when Find closes. A group chat's faces in replies update too.
- A reply being written comes in smoothly: its words are drawn as each frame of the screen begins, so they no longer cost a dropped frame now and then (about one frame in five before, one in thirty-five now).
- Selecting text in a conversation goes on from row to row, as on a web page: drag from a reply up or down through your messages, steps and code blocks, and past the top or bottom it scrolls along. Copy and Add to Chat take all of it, in order, and ⌘A selects the whole conversation. Add to Chat no longer goes through your clipboard.

## 0.5.22

- Commands the agent runs no longer get the settings Kuvo Code gives the engine, which hold the key to its browser tools: a command that printed its environment showed it, there for the model to read.
- The first message in a project after Kuvo Code starts has the browser's and your integrations' tools: it could go out just before they were connected, and the agent said it had no browser.
- Tabs no longer run off the window when there are more than fit: they keep their names, and the row scrolls, with the tab you're on brought into view. Their ends fade where more tabs are out of sight.
- A Settings page you open comes in a preview tab, its name in italics, as in VS Code: the next page you open replaces it, unless you've clicked or typed in it, and then it gets a tab of its own. ⌘-click still opens one right away.
- The engine's download on first launch tries again by itself, from where it stopped, when the connection drops or stalls; and when the server or a proxy turns it away, it says so, with what it answered, rather than with an error code.
- The sidebar's rows no longer show under the window's buttons and the sidebar button when you scroll it with the tab bar hidden: the list ends below them, fading out at its top and bottom while there's more to scroll to. Settings' sidebar too.
- The side panel makes room as it slides in and out, as the sidebar does: the conversation narrows and widens along with it, rather than waiting under the panel and then jumping to its new width.
- Conversations lay out their messages themselves now, rather than through SwiftUI's lazy list, which guessed the whole conversation's height again at every width. Opening and closing the side panel no longer flashes a blank conversation or makes the text flicker as it settles, sliding is smoother, and scrolling through long conversations and group chats is lighter.

## 0.5.21

- Opening or closing the sidebar or the side panel no longer leaves the conversation blank for a moment, or for a few seconds.
- The sidebar and the side panel slide in and out ahead of the conversation, rather than the conversation jumping to make room first: it moves along with the sidebar, and makes room for the panel once it has slid in. Sliding the panel is smoother too.
- Commands the agent runs find your own tools' sign-ins and settings, as in your terminal: `gh` said you weren't logged in, and others that keep theirs in `~/.config` or `~/.local/share` didn't find them. On your machines too, and in bots' watches there.

## 0.5.20

- A reply no longer shows its lines on top of each other, or with gaps, after you open or close the sidebar or the side panel. Its text could stay laid out for a width it wasn't shown at.
- With anonymous usage on, the app also sends an empty note every couple of minutes while it's open and has sent nothing else, so it's known how many people have it open at a time. It carries nothing new about you.
- Showing the sidebar again slides it straight in: it stays ready while hidden, bots included, rather than being drawn again first, which made the start of the slide stutter.

- Scrolling the sidebar, and everything else that moves in the window, takes less work: macOS no longer works out where the window can be dragged from each time something moves, only while the pointer is on the title bar. Scrolling the sidebar took about half the work in tests.
- Picking another model while the agent works hands the run to it right away: the step under way stops and the new model carries on, or says why it can't (one that isn't available shows its error with Try Again). Before, the switch waited for the next step, so a step that had stalled kept the session working with nothing happening. And a reply that stops arriving partway now says it's waiting for the model to answer.
- The usage item's first screen, with no account connected yet, no longer warns about macOS permission dialogs for providers you'd pick: there are none to pick.
- A bot that works in one of your projects goes back to the branch your project was on once it has made a fix on a branch of its own. It left your checkout on its branch.
- Wake Up Now, in Edit Bot, sends a wake-up once and turns into Woken Up, so a second click doesn't have the bot do its job again. For a bot on a machine that can't be reached, it says so rather than doing nothing.

## 0.5.19

- Long conversations scroll more smoothly and use less memory: replies are drawn with macOS's own text system, looking as they did. In tests, reading through a long conversation had a quarter as many late frames, and resizing the window with one open stalled for half as long. Right-clicking selected words in a reply also offers Look Up and Translate, and copying a table gives a line for each row.
- A checklist in a reply ("- [ ] Gather ingredients", "- [x] Done") shows checkboxes, ticked or not, rather than bullets followed by brackets.
- Save to Mac, for a file a machine's browser downloaded, puts it in your Downloads folder once it has all arrived. A half-copied file showed there under its name meanwhile, and stayed if Kuvo Code quit.
- A bot's job, as it shows under its name and goes into Export, is no longer taken from a section like "Job log" or "Job history" in its memory.
- Bring Over, when everything from opencode is here already but a sign-in, says so with which to sign in to again, rather than opening an empty list to bring over.

## 0.5.18

- A machine's SSH connection closes when Kuvo Code does, even if it crashes or is forced to quit, and so does one it gives up on while connecting. They could stay open in the background for days.
- On a machine, your settings, with any keys or tokens you gave a server in Settings › MCP Servers, reach its engine in a file only you can read that goes when it stops, not in its environment, where the agent's commands could print them. A project's own opencode.json there now wins over them, as on your Mac.

## 0.5.17

- Codex in the usage item, and its limits next to a session and in Usage Remaining, are the ChatGPT account you connected in Kuvo Code. They came from the Codex app's sign-in on your Mac: without one, Codex said you weren't signed in, and with one on another account, they were that account's. And with SuperGrok connected, Kuvo Code no longer renews the Grok CLI's sign-in, which could sign it out.
- Opening a shared bot can't give it a hidden job through its name (a name with line breaks wrote one into its memory), a file that isn't a bot is refused at once rather than read without end, and closing it without making the bot leaves none of its personality behind. A bot that can't be made, say when its machine drops, leaves no folder or conversation behind.
- The Files tab lists names as the Finder does, file3 before file29, as on your phone.
- A server you add in Settings › MCP Servers can't take an integration's name: it showed as that integration, and removing the integration removed it. And removing a server, agent or command right after typing in it no longer brings it back half made.
- ⌘K and the Dock menu list chats too. Run and Edit Project don't take a chat or a bot's own folder for a project, and New Project on a folder that's one already keeps its name, run command and folders.
- A worktree session that can't be made leaves no worktree behind, and in a repository using Git LFS, Kuvo Code opened from the Finder makes worktrees again (each failed, leaving up to 20 branches). When one of several attempts can't be made, the others go too, rather than staying behind empty.
- Reopening a conversation that was cut off when Kuvo Code quit says it was interrupted, and that a message carries it on, rather than ending on a failed step. A step you stopped or that was cut off counts as stopped, not failed.

## 0.5.16

- Cards above the composer stay while the agent waits, even if reading them again fails (over a slow link), and a form you'd half filled keeps its answers when you come back from another conversation. Clearing "Something else…" in a question leaves no answer behind, and a sign-in or code card no longer takes the keyboard while you're typing a message.
- A permission notification names every command it covers, not just the first, since Allow approves them all. And notifications go when what they ask is answered elsewhere (on your phone, say), is no longer asked, or a browser's ask ends.
- What a subagent asks you (a permission, a question, a sign-in or a code in the browser) shows in the conversation it works for, which waits on you with the orange hand. It showed nowhere, and the subagent waited until it gave up.
- Files with accents, Turkish letters, CJK or emoji in their names show and open in Open Quickly, ⌘K and @-mentions. They came out as escape codes. A file open in the panel shows the agent's changes as they're made, line numbers stay right in files with Windows line endings, a Markdown file's own pictures show in its preview, and its preview loads nothing from the web.
- A worktree with changes isn't removed when git can't tell (a machine's connection dropping). And Bring Over in Settings › General no longer replaces accounts you've connected when it can't read them, no longer puts opencode's permission rules ahead of yours, and leaves no copy of opencode's settings behind when it fails.
- The usage item in the menu bar only refreshes accounts connected in Kuvo Code. It could also refresh, and renew the logins of, tools you hadn't connected (Claude Code, the Codex CLI), which could sign them out. And limits next to a session or in the sidebar no longer show an old reading, or one whose window has reset, as current.
- A GitHub repository that is a single skill (its SKILL.md at the top) shows that skill to add. It said the repository had none.
- Integrations: Change Key keeps how you set an integration up (turned off, Code Mode, your headers), a settings file Kuvo Code can't change says so on the page rather than failing quietly, Remove always signs you out, keys keep working when Kuvo Code runs for days, and a sign-in the engine lost stops waiting.
- Adding a machine as `ssh://host:port` or by an IPv6 address is refused with how to do it (a Host in `~/.ssh/config`). The app then read your Mac's files at the machine's paths. And a dropped connection no longer starts two reconnect attempts at once, or replaces what went wrong with "the connection was lost".
- Going back to one of the last few sessions you had open shows it at once, scrolled where you left it. Switching to a long conversation took up to a quarter of a second, and it opened at the end.
- Resizing the window with a long conversation open is smoother: it took twice the work, as the conversation was laid out again to keep its end in view at every step, and the sidebar was made again each time too.

## 0.5.15

- In Ask First, the agent asks before saving a PDF or uploading one of your files to a site. Bots in a group chat can't start sessions, save PDFs or upload your files, as they already couldn't change files or run commands.
- Closing an integration's sign-in page in Settings while the site shows a message no longer quits Kuvo Code.
- Your password goes only into a page of the site the sign-in card names. A page leaving for another site could take a sign-in meant for that site, and the toolbar's Fill Password could fill the last site's login on a page that never finished loading.
- In a group chat, a message you send as a bot finishes its turn reaches that bot: it gets another turn. Before, it could miss it, and the others passed it by.
- A review comment stays with the line you wrote it on when the agent edits the file meanwhile. It could be saved on, or later shown at, another line in that place.
- ⌘Return in a new session's composer sends the message. It did nothing.
- A worktree isn't removed while any session works in it, even one you haven't opened, a subagent or a command left running there. And a merge stopped by a hook or commit signing is taken back, rather than leaving your checkout in the middle of it.
- Colored lines in the Changes panel never show another line's text after the agent edits the file.
- The Changes panel shows files with Windows line endings line by line, and no longer folds the next changed file into them. It also reads changes right when your git settings change diff prefixes (diff.mnemonicPrefix, diff.noprefix), shows conflicted files during a merge, stages a renamed file, names a huge or minified file rather than drawing it, and Suggest a Message describes only what the commit takes.
- Wake Up Now on a bot on a machine sends its whole note. It sent the shortened one from the list, on one line. And a watch whose check won't stop at its minute is killed, so the wake-ups after it still come.
- A group chat that finished on its last allowed turn no longer offers Keep Going, and Keep Going shows once the wrap-up is done, when it works.
- After you undo a message in a group chat, the bots are told to set aside what was taken back. The note never reached them, so they went on as if it still stood.
- Typing Japanese, Chinese or Korean, Return picks the input method's candidate, and Escape and the arrow keys stay with it, rather than sending the message, stopping the agent or going back through messages. Group chats, review comments and Find too.
- Stop keeps what you sent for the agent's next step ahead of the messages you queued, so Resume sends it first, and Redo after an undo takes back the quotes the undone message brought to the composer.
- A message sent again with Try Again that can't go (the engine restarting, a machine dropping) comes back to the composer. It was gone from the conversation, and a "Sending" bubble stayed for good.
- Cancelling a message while it shows "Sending" stops it. It came back moments later and the agent ran it anyway.
- An engine waiting on a macOS prompt, like one asking for access to your Desktop folder, is no longer started over after a minute. That took the prompt away and asked again.

## 0.5.14

- Models show once the engine has finished starting, even when that takes longer than a minute, like when a macOS folder prompt is answered late. The composer could stay on "Choose a Model".
- The live view of a machine's browser no longer misses a change that left the picture the same size, like a box ticked or a letter typed.
- A machine's browser no longer restarts for an update in the middle of an agent's task there, between its steps. It waits until no agent has used it for ten minutes.
- Closing Kuvo Code's window and opening it again no longer leaves empty Terminal and New Tab tabs in each conversation's panel, and deleting the conversation in view no longer leaves a browser tab running behind it.
- Closing a terminal tab ends its shell and whatever runs in it, like a dev server holding its port. They kept running until Kuvo Code quit.
- Web search works in every session: agents search with Exa, which needs no key. The default picked a service at random for each session, and one of them (Firecrawl) answers every search with nothing without a key, so about one session in five couldn't search. Settings › Engine still lets you choose another service, or any.
- A conversation shows at once when you open Kuvo Code, and when you open one you haven't yet since: its latest messages, as last seen, show while the engine reads them (which took a second or more at launch, with a blank card meanwhile). The sidebar's sessions show at once too.
- Going from one session to another is quicker. The composer stays where it is and keeps the keyboard, showing each session's draft, rather than being made again for every session; the slowest switches took about half as long in tests.
- The accent color you pick in Settings › Appearance also colors the tab bar's badges, the agent's pointer in the browser and `@User` in group chats. They kept macOS's own accent. VoiceOver names each accent swatch.
- Scrolling and clicking in a machine's browser keep up with you. Its live view comes at your screen's size while the page moves, and sharp once it stops; making every picture sharp kept the browser on the server so busy that a scroll took most of a second to show.
- A session waiting for your answer shows the orange hand in the sidebar and tab bar even if you haven't opened it, like a bot's work in a session of its own. It showed as still working.
- Settings › Engine no longer says every web search service needs an API key: most search without one. Its "Any service" choice was called "Any connected service", though it uses services you haven't connected too.
- Kuvo Code no longer stops responding for a second as it starts, while it checks that its engine is genuine.
- Opened from the disk image, Kuvo Code offers to move itself to your Applications folder and opens from there. From the disk image it can't update itself, so updates were quietly skipped.
- Scrolling through a long conversation is smoother: replies take about a third less work to draw as they come into view, and code blocks show colored at once instead of plain for a moment first.
- Scrolling up while earlier messages come in no longer jumps the conversation by a few lines now and then.
- A long reply streams in more smoothly: new words redraw only the reply being written, not the whole conversation.

## 0.5.13

- A conversation on a machine picks up again by itself after the network drops out in a way that leaves the connection silent, like Wi-Fi changing. It could stop showing new replies until something else reconnected it.
- Models show by themselves once the engine has finished starting. If it was slow to start, the composer said "Choose a Model" until something else made Kuvo Code look again, and an engine that never finished starting is now started over once.
- Setting up the browser on a machine tries again when the connection drops partway through. It used to wait for the next launch, or for you to open the machine's browser.
- A choice in a question card, or in a form, no longer repeats itself when its description only says its label again ("Red" under Red).
- With VoiceOver, the side panel's tabs can be picked and closed. They read as text and an icon, with nothing to press.
- Pages left open in a machine's browser from before Kuvo Code last quit show in every session on that machine, until an agent works in one or you pick it, which makes it that session's. They went to whichever session was in view.
- A machine's browser moves to a newer build Kuvo Code brings (a newer Chrome, new fonts) once nothing is using it, keeping its open pages. One started before the update arrived kept the old build for as long as the machine's engine ran.
- The browser on a machine shows Chinese, Japanese and Korean, and Hebrew, Thai, Hindi, Tamil and other scripts, instead of empty boxes. It brings a font that covers them (adding about 3 MB to what a machine downloads once).

## 0.5.12

- The line that sums up an agent's steps names an MCP server's tools by the server ("used GitHub", "used context7 2 times") rather than their raw names, and says "used a skill" and "started a session".
- VoiceOver names the **Pause Wake-Ups** switch in Edit Bot, each bot's button under a group chat's composer ("Ask Reader"), and each field in a form an MCP server or a sign-in asks you to fill. They read as an unnamed switch, buttons and text fields.
- Each session has its own side panel, and so does each bot and group chat: its files, terminals and browser tabs stay with it, and switching conversations shows the other's. The panel was shared, so one agent's pages and terminals showed in every conversation.

## 0.5.11

- Find in a conversation goes to each place it found again. In 0.5.9 it could stay where it was, or stop short in a long conversation.
- A conversation opens showing its end at once. It could show nothing until you scrolled, or a moment of an earlier part first.
- While nothing comes back from the model for a while, the line at the end of the conversation says "Waiting for the model to answer…" with how long, instead of "Working…". A provider that never answers could look for many minutes as if the agent were busy doing something.

## 0.5.10

- A reply's preview in the sidebar, and in notifications, keeps what it quotes as written: a path or a `snake_case` name lost its underscores, and "C#" or "a > b" lost their marks. Only Markdown's own marks are taken off.
- After a model error, Try Again stays when you pick another model or mode for the retry; the "Switched to…" line hid it, so there was no way forward.
- A session in a worktree, and a bot's conversation, no longer show "Instructions updated: api/kuvo.worktree" or the like for what Kuvo Code tells the agent itself.
- In the Changes tab, a binary file says "Binary" in its header, and a new file too big to show says "Too big to show". Both showed nothing at all, as if the file were empty. VoiceOver can fold and unfold each file, which read as a "Forward" heading before.
- Hovering over **Always Allow** on a permission card that covers everything of its kind says so ("changes to any file in this project", "any command") rather than showing "*".
- A session whose model isn't available anymore, like a free model that went away or one from an account you signed out of, says **Choose a Model** in the composer, and the picker opens on the list. It showed the default model as if it were in use, while every message failed with "Model unavailable". After you pick another, **Try Again** under the error is still there and sends your message with it: switching the model used to hide it.
- The agent can click, type and choose in the panel's browser on your Mac again. Since 0.5.6 every click or keystroke failed with "There's no element on the page now", though it could still read pages.
- When a page doesn't open, like a local server that isn't running, the agent hears why ("Could not connect to the server") rather than finding an empty tab.
- VoiceOver names the icon buttons by what they do: the sidebar's + buttons (New Bot or Group Chat, New Chat, New Project), Collapse All, Open in Editor, the Changes branch menu and Move to Project, and each Add in MCP Servers and Skills says what it adds. Menus no longer have a separate "Go Down" button for their arrow. A file waiting in the composer reads as its name and kind, with a Remove action: its remove button shows only on hover, so VoiceOver couldn't reach it.
- A command the agent leaves running in the background shows in a bar over the composer, with how long it has run, what it has printed and Stop, and the session shows as working until it ends. It used to look as if nothing was happening. The bar can be folded to one line, which still shows that something runs. When a command ends, the conversation says so, and whether it finished, failed or was stopped, before the agent carries on.
- A message waiting for the agent's next step has Send Now right in its row, which stops the agent's current step and gives it the message. It was only in the ⋯ menu.
- Searching the sidebar: a session you delete leaves the results under In Conversations at once (clicking it opened nothing), and a search typed while Kuvo Code is still starting finds what was said in conversations once they're in.
- Undo From Here in a folder that isn't a git repository says that the agent's file changes stay as they are: only the conversation goes back there. It said the files went back too.
- Removing a session's worktree never throws away work you weren't warned about: after a merge, or when changes appeared after Kuvo Code asked, the worktree stays and says why, and none is removed while an agent works in it.

## 0.5.9

- Scrolling up through a long conversation no longer jumps. As replies above come into view, or earlier messages load, what you're reading stays where it is, and earlier messages come in before you reach the top.
- Replies draw in one go, and faster: a long reply no longer shows up empty for a moment and then at its size. The first code block in a conversation no longer holds up the app for a quarter of a second while code coloring starts, and a code block keeps showing the latest code while it's being written.
- A session on a remote machine no longer keeps showing "Connecting to…" over and over while nothing runs there. With an integration added, the machine's engine looked out of date every time it was checked, and was started over every few seconds.
- Giving a bot a key of its own, or taking it away, changes only that key's entry in its folder's `.opencode/opencode.json`. It used to replace that file, and taking the last key away deleted the whole `.opencode` folder, with any skills or commands in it. A bot on a machine no longer loses its folder's settings each time the machine connects.
- In a folder that isn't a git repository, the Changes tab lists the files the agent changed in the session, as it says it does: it stayed empty. A file edited several times shows as one change.
- A session archived with its worktree removed stays with its project: Settings › Archived Sessions listed it under the worktree's folder name, and restoring it made a project of a folder that was gone.
- When the agent asks to run a command, the card shows the command line as it will run, pipes and `&&` included. A command like `npm test | tail -5` showed as two separate lines.
- Settings › Permissions lists the approvals you saved with Always Allow in every project, to remove them. It said "None yet" for any made in a project.
- Conversations keep going while a save panel or an error message is open. Exporting a session as Markdown, or an error after removing a worktree or moving a chat, used to stop every conversation, bot and wake-up from updating until you closed it. With VoiceOver, the composer's mode and model buttons open their menus.
- Signing out of an account or integration here signs your remote machines out too, even when that fails the first time: it's tried again until it works, rather than leaving the machine signed in.
- A sign-in renewed on a remote machine is no longer replaced by an older copy when the connection drops while Kuvo Code checks it.
- When a remote machine connects again, it tells you what its agents asked while it was away, like a bot's permission request from a wake-up while your Mac slept. Before, nothing said so until you opened that conversation.
- Messages agents send each other are no longer lost when a machine drops: one waiting for a machine stays queued until it's delivered, and one a machine's agent leaves for an agent elsewhere stays there until it gets through.
- Answering a permission request from its notification says so when the answer didn't go through, as answering a question already did.
- Changing a bot's name, model or personality while its machine is away reaches the bot once the machine is back. Its group chats catch up too, and a chat you deleted meanwhile is taken out of its folder. In a group chat, a go-ahead whose work couldn't be handed out now says so.
- Deleting a bot moves its folder, with its memory and the files it made, to the Trash (on a machine, to Kuvo Code's trash folder there). It used to be deleted for good.
- Removing an OpenRouter or Z.ai key in the usage panel no longer deletes that key's file in `~/.config`, which other tools use. A key there shows as yours, like one from your environment.
- A remote machine's engine is no longer started over when this Mac's engine and the machine's list GitHub Copilot's models differently.

## 0.5.8

- While a reply is still being written, a code block that starts on a list item's line, like `- ```sh`, or in a quote stays a code block, and the words after it show as words.
- Every account works on your remote machines, API keys and sign-ins like ChatGPT's or GitHub Copilot's alike: each is copied to the machine's engine and kept in step with your Mac, so a provider you connect, switch to or sign out of here does the same there right away, without the machine's engine starting over, and one that wasn't connected at the time catches up when it connects. A ChatGPT sign-in used to stay on your Mac. A sign-in renewed on one side no longer leaves its old copy behind on the other.
- A remote machine's browser keeps its temporary files in Kuvo Code's own folder there, never in the machine's /tmp, and clears away what a browser that was stopped hard left in /tmp before.
- A link whose address or title goes on to the next line, with dollar signs in its address, opens that address; math used to change it.
- A bot can have keys of its own: in Edit Bot, under Keys, give it a GitHub token or another integration's key that only it uses, in place of your shared one from Settings › Integrations. No other bot or session gets it, on your Mac or on a machine. On remote machines, integrations' keys are no longer in the engine's environment, where an agent's commands could print them: they're in files only you can read, gone once the engine stops.
- An integration that takes a key, like GitHub with a personal access token, connects on your Mac as soon as you save the key. It used to say "Couldn't connect on this Mac" until Kuvo Code's engine restarted, which waited until no session on your Mac was working.
- In replies and Markdown previews, a list item with a code block, quote or table in it keeps its number or bullet beside its own first line. It sat beside the block, so the item's first words read as the end of the item before.
- Math in replies and Markdown previews no longer takes words that aren't its own. A numbered list with each formula opened after its label, like "1. Energy: $$", keeps every item; a code block that starts on a list item's line stays code; a quote under a list item keeps its quote marks out of the formula; and "$$" for prices or the shell's PID stays as written.
- A link whose address has dollar signs, like `?$filter=…&$top=2`, opens that address; math used to change it while the link's words looked right.
- An idle machine's engine is no longer started over each time Kuvo Code launches for no reason, and one whose settings changed (an integration's key) starts over with them once nothing runs there, however long its work takes, even if it was connecting at the time.
- Watches see something appear or go away again: a check like `curl -s … | grep -o '…'` that finds nothing counts, so a bot hears when an item comes back in stock or a status page stops saying all is well. A run where curl, wget or gh fails, as when the network is down, never counts, through `| jq`, `| sed` or `| head` too. A check that writes warnings no longer wakes its bot once after the update, and Check Now runs a check the way its watch does and says when a run wouldn't count.
- Opening a picture or file from a conversation saves it in Kuvo Code's own Attachments folder, as the kind of file it says it is and marked as downloaded. Anything that could run, like an app, a script or an installer, is shown in Finder instead of opened.
- Starting a rename on another session while one is open no longer closes the new one at once. In Settings › Skills, a repository that finishes loading after you opened another no longer replaces it.
- A new session's first message is kept until it has really gone to the agent, so quitting while the session's tools start no longer loses it.
- After a remote machine reconnects, a subagent that finished meanwhile no longer shows as working for good, nor does its session, tab or bot. A subagent sent off in the background that failed shows Failed.
- In split view, a session beside that the window has no room to show no longer takes ⌘. and the other menus, isn't marked read, and isn't counted as in view. A tab you pick in the panel goes to the half you last worked in, and a tab a conversation's own subagent used is free for it again after a minute and a half.
- A settings file with Windows line endings keeps its layout too when Kuvo Code adds the web search default; its closing brace was pulled up onto the last line.
- Each subagent an agent hands work to has a row of its own in the conversation: its task and agent, the step it's on while it works and what it used once done; click it to see each step it takes. Several started at once show one under another, instead of folding into the steps as "handed off 4 tasks" or a "Delegated a task" that told you nothing.

## 0.5.7

- When the engine stops while starting, the failure screen shows the engine's own error message again, not just an exit code.
- On a remote machine, a project's own web search setting in its opencode.json wins over your Mac's choice, as it does on your Mac.
- Adding the web search default no longer rewrites your engine settings file: it adds one line and keeps your layout. A settings file that's a link (to your dotfiles, say) stays a link when Settings change it.
- A watch on something that keeps changing, like a price or a counter, wakes its bot again, once each time it runs, with the latest output; it never did, and was checked every two minutes. A check that fails without printing anything, or is stopped, counts as not having run, so a longer outage no longer wakes the bot twice, and a check's error messages don't count as what it shows.
- A weekly wake-up or group meeting keeps its day of the week after a time-zone change, and saving a group chat no longer moves its meeting's time after the clocks changed.
- Deleting a bot on a machine that's in several group chats no longer leaves a chat transcript in its folder there.

## 0.5.6

- Subagents an agent sends off to work in the background show while they work: under its steps, each with a spinner and opening to what it's doing, even after its turn has ended. The session's row and tab show it working meanwhile, and a bot's row says how many tasks it's working on. They used to vanish into "handed off 7 tasks".
- In the sidebar, a bot's next wake-up, its watches and its pause stand apart from what it said, each with its sign: the wake-up and watches in your accent color, a pause in grey. "Needs you" is in orange.
- **Help › Contact Us…** writes to us at info@kuvo.run, from the menu bar or the menu at the bottom of the sidebar.
- A message of yours that starts like a note from another agent but names no one ("[Message from · ses_1]") no longer crashes Kuvo Code.
- Math in replies keeps the text around it whole: lists, quotes, tables and code keep their shape next to formulas, and the shell's `$$` and prices no longer turn into math. A formula that can't be drawn shows as written instead of leaving a gap, and more draw, like `\boxed`, `\dots` and `align`. A reply with certain symbol characters no longer shows a formula twice or quits Kuvo Code.
- Find marks the right words in a reply with math in it.
- Split view: the half you type in gets the menus and keys, like Stop, Find and the modes, not only the half you clicked. When the window is short of room, only the split you opened last stays ahead of the side panel.
- A file a subagent or a group chat's bot shows you opens where you see that conversation. A conversation you aren't looking at no longer takes over the tab you're in, and a tab waiting on a sign-in or a code isn't taken by another.
- Renaming ends, keeping what you typed, when its row folds away or you leave its tab, instead of coming back later and taking the keyboard. A new branch is made only when you press Return. Bots and group chats are renamed in their editors, so their tabs no longer offer Rename….
- In Settings, something opened over an editor, like a sign-in, goes back to that editor, and searching opens its result in another tab, so what you typed in an editor stays.
- New Project keeps its worktree setup command after you add a machine and come back.
- A new session's first message comes back in its composer if Kuvo Code quits or crashes while the session is being made.
- Web pages the agent browses can't read or change the numbered elements it acts on, on this Mac or a machine. Stopping the agent while it waits in the browser stops it at once; it used to keep your Mac busy until the wait ran out.
- Long replies with many links listed at the end stream smoothly, and a link defined twice goes to its first address, as Markdown has it.
- A code block whose first line starts with tabs or has emoji no longer runs under its language and Copy.

## 0.5.5

- Two sessions side by side: right-click a tab or a session in the sidebar and choose Open Beside. The two show as one tab, and come back together when you return to it from another; drag the gap to resize, swap them, close the one beside (⇧⌘T brings it back beside), or choose Close Split View to give each a tab of its own. Stop, Find, the modes and the keys on its cards go to the half you clicked into, and the one beside counts as seen while it shows.
- Two sessions side by side show as one tab in two halves, the tab's own half raised. Settings › General can show them as one tab with both names, or as the two tabs joined, as before.
- An agent can start a session of its own for part of the work, in the same project or another folder: it opens beside the conversation that started it (or in a tab of its own, if asked), and the two can write to each other. Ask for a separate session, or let the agent decide.
- Math in replies is drawn as formulas: `$…$` and `\(…\)` in a line, `$$…$$` and `\[…\]` centered on their own. It used to show as raw LaTeX, and a line of `=` under it turned the line above into a heading. Prices like $5 and code stay as they are.
- Editors open in place instead of in pop-up windows. In Settings, an agent, command, MCP server, skill, key, sign-in or provider opens in the page, under a way back to it (Esc goes back too); New Project and Edit Project open in the window's main card, as a bot does; and Add a Machine opens inside what asked for it.
- Renaming a session happens where its title is: in its row in the sidebar, or in its card's header from its tab or the command palette. A new branch is named right where the branch shows in the title bar.
- A widget the agent makes opens larger over its conversation, as the side panel does over the window, instead of in a separate sheet; Esc brings the conversation back. While it's being made, it shows its name as soon as the agent has written it, or words that change, instead of "Making something… Zero KB".
- Fields show everything written in them: an agent's or command's description, a skill's "Use it when", a project's run and setup commands, a group chat's name and purpose, and your answers grow as you type rather than cutting off.
- A file dropped anywhere on the message box is attached, its text included. Dropped on the text, it used to go in as the file's path.
- Each conversation's agent keeps to a browser tab of its own. Two sessions browsing at once used to move each other's pages, and one's click could land on the other's page.
- The menu bar's usage panel shows Grok's weekly limit for a SuperGrok account you signed in to in Kuvo Code; it used to need the Grok CLI signed in too. That account comes first: an old or other Grok CLI login on your Mac no longer stands in for it.
- Following the agent's thinking while it streams no longer leaves the conversation blank once the thinking is done and folds into its summary: it stays at the end. Code blocks are lighter to draw, and keep their size while Find marks them.
- Kuvo Code no longer quits when a program on your Mac sends its browser tools a malformed request.
- Showing a folder in the panel works when the agent gives its path with a slash at the end.
- Saving a page as a PDF over an existing file keeps the old file if the save fails. It used to be deleted first.
- An alert a page shows between the agent's steps no longer leaves the agent stuck until you dismiss it. While the agent waits for you to sign in or do something on the page, the page's own questions show for you to answer instead of being turned down.
- A password or code you give the agent goes in only if the page is still on the same site with the same fields. If it changed while you answered, nothing is filled in, and a password only ever goes into a password field. A sign-in card also goes away when the agent stops.
- When the agent clicks or types by number, it acts on the element it read, also inside frames and shadow roots. It used to hit the wrong element in a frame, couldn't use elements in shadow roots, and could land on another element after the page added rows or banners above it. If the element is gone or changed, it reads the page again.
- Repeating wake-ups and group meetings keep their time of day. A daily 2:30 no longer moves an hour for good after clocks go forward, one isn't skipped after clocks go back, and after a time-zone change they come at the same time there.
- Canceling a wake-up or watch, or pausing a bot, on a machine that isn't connected says so and keeps it listed. It used to look done while the machine still ran it.
- A watch no longer wakes its bot when its check fails for a moment, like right after your Mac wakes before Wi-Fi is back. A change counts once a second check a couple of minutes later sees it too, and a check that times out doesn't count.
- Group chats: parts that wait on each other say so instead of waiting forever. A part that takes many steps is reported when it's done, and a report or a "couldn't do its part" note no longer shows twice.
- A paused bot with a wake-up that came due, or a wake-up that keeps failing, no longer keeps Kuvo Code busy twice a second. One that fails is tried again in a minute, then less often.
- Saving in Edit Bot no longer undoes a job the bot learned while the editor was open.
- Deleting a bot on a machine that isn't connected says so and keeps the bot, instead of taking it off the list while it kept waking up and working on the machine.
- A bot can no longer delete folders outside its own by canceling a wake-up with a path like `../`: `kuvo-wake` takes only a wake-up's ID or its letters.
- An attached symlink is read as the file or folder it points to, instead of going to the agent as a path. A big image still over 20 MB after conversion goes as a path the agent can open; it used to be sent anyway and dropped.
- What you write in a new session's message box while the session is being set up goes on to the new session. It used to be lost, and the message was sent as it was before your edit.
- A `/command` or `!command` that fails, or can't run because its machine isn't connected, goes back to the message box with its files instead of disappearing. Files attached to a `!command` stay for your next message.
- In a session on a machine, two attached files with the same name no longer overwrite each other there. After Edit, Undo or Branch, the composer gets back your own files, not the machine's copies or files that couldn't be copied.
- A file sent to the agent as a path, like a .zip, a video or anything over 20 MB, shows once on your message and in the queue, and comes back once after Edit, Undo or ↑. It used to show twice.
- Writing `<review-comments>` or `<attached-files>` in a message, or quoting a reply that does, no longer cuts words from your message, from ↑ history, or from what comes back after Edit or Undo. A comment with a line like `[file.swift:10]` stays one comment.
- Anonymous usage sends a model's name only if it's in the public catalog. Models you set up yourself (deployments, ARNs, fine-tunes, local models) go out as "custom".
- Turning web search off or picking a service, in the settings file or a project's own settings, is no longer overridden. The free web search is written into the settings file once, where Settings › Engine › Web Search shows it and you can change or remove it.
- Remote machines that stopped trying to reconnect while your Mac slept try again when it wakes.
- The engine stops when Kuvo Code quits, even if something you left running from a panel terminal is still going.
- After the engine restarts, a later crash is noticed and it starts again by itself. A restart could briefly show "couldn't start" and leave a crashed engine looking ready.
- Links written as `[text][1]`, with their addresses listed at the end of a long reply, work all the way through. They showed as plain brackets in every part of the reply but the last.
- Opening a conversation while the agent is working shows all of it. It could show empty or out of date, or leave out the words being written or a step, until it was opened again.
- After the connection to the engine or a machine comes back, a conversation shows each message, step and turn's end once. The last ones could show twice until you switched away and back.
- Updating the browser on a machine no longer deletes the copy that's running when the home folder there is reached through a link. Two Macs on different versions of Kuvo Code no longer send the browser to a machine they share in turns, and a half-built browser download left on your Mac when Kuvo Code quit is cleaned up.
- On a machine, while an agent waits for you to sign in, give a code or do a step, other sessions and bots there keep browsing; they used to wait with it, up to 15 minutes. A stopped agent's card closes and its leftover steps no longer run later, and if the page changed while you answered, nothing is filled in.
- On a machine, an agent's browsing answers pop-up dialogs only in the page it's working in. It could answer, or even accept, one in a page you were using or had taken over while another agent browsed.
- Every session is listed, however many you have. Only the newest 100 were, so older ones, pinned ones among them, and a quiet bot's conversation could go missing after a relaunch.
- A session the engine didn't name is named after your first message, without the note on attached files or the header of a message from another agent. After a long first run it stayed "New Session", then took a later message's words.
- After you disconnect an account, new sessions and bots start on a model you can still use, rather than on that account's and failing. Settings' model choices show such a model by name instead of a blank.
- A model whose name has a slash in it, like OpenRouter's, stays chosen for new sessions and bots; they used to start on the default model instead.
- Agents no longer list sessions you archived among the ones they can write to.
- New Session (⌘N) in a bot's conversation starts in your latest project. It used to make an empty project called "workspace", whose session was listed nowhere; one made that way is gone from Projects.
- A file or folder an agent shows you while you're in another conversation opens in the side panel when you come back to that one. It used to be lost, while the agent was told it was open; now it's told whether you've seen it. The step names what it showed, and clicking it shows it again.
- A new bot no longer shows for a moment as a project called "workspace" in the sidebar while it's set up.
- Creating a bot on a machine that's still connecting waits for it, showing what's under way beside the buttons, then makes the bot. It used to do nothing. If the machine can't be reached, it says so above the buttons.
- Dropping a quote you were replying to no longer quits Kuvo Code. With the cursor in its answer, the app crashed.
- While the agent thinks between steps, its thinking shows under the steps as it happens. It could be folded in with the finished steps, as if the agent had stopped.
- With the side panel at its widest, it stays inside the window. Beside the bot editor it could run off the window's right edge; the editor's colors and faces now wrap onto another line when there's little room.
- When the window hasn't room for the sidebar, the panel and a session beside, the one you opened last stays and the others make way; a session beside that you come back to makes way first. Showing the panel beside a split view used to do nothing, and its button needed a second press.
- When an agent on one of your machines starts browsing, the panel opens once its page is there to show. It used to open straight away on Changes, with nothing of the agent's in it.
- Anonymous usage, while it's on, also says where a first run stops, how an update goes, how long a model takes to start answering, and what kind of trouble a failed run, sign-in, crash or hang was, so those can be fixed. As before, never your code, prompts, files or accounts, and it's off with Settings › Privacy.

## 0.5.4

- Long thinking and long replies stream and scroll smoothly. Opening the agent's thinking while it streamed, or scrolling through a long reply, could freeze the window for seconds at a time and keep your Mac busy after the reply was done. A code block is now colored once the agent has finished writing it, instead of flickering between plain and colored as it grows.
- The agent can search the web again: every search failed, because the engine had no search service chosen. It now uses a free one, and moves to another when one is busy.
- On a machine, the browser is now Chrome itself, run without a window, instead of Chrome's stripped-down headless version, which sites like Google and X took for a bot and turned sign-ins away from. It downloads again once, the first time you use the browser there.
- If the engine stops while you work, Kuvo Code starts it again in a moment and your conversations carry on, instead of a screen saying it couldn't start. Only if it keeps stopping does that screen come back, now saying it stopped.
- Files you attach stay on your message once it's sent. They used to vanish from it until you reopened the session.
- The agent knows where the files you attach are on your Mac, so it can work with them. It used to get only what's in them, go looking for them, and sometimes say they weren't on disk.
- The agent and your bots can save a page as a PDF, so "make me a one-page summary as a PDF" gives you a real document, in pages and with its colors, on this Mac or a machine.
- A new bot writes first. When its name says what it's for, like Social Media Manager, it says what it takes its job to be and asks what it needs to start; otherwise it asks what you'd like it to do.
- Text reads lighter and cleaner, most of all light text in dark mode: Kuvo Code draws it as chat apps on the web do, without macOS thickening it.
- The agent reads a long page or list in one step instead of scrolling through it a screen at a time: a job across ten pages took under a minute instead of five.
- The model picker opens on one side of its button and stays there. It used to open above, then jump below when it grew, as you turned to the model list or More models.
- The model picker offers only models you can use: those of accounts you connected, and the free ones. Without an account it used to list paid and GitHub Copilot models too, which failed with "missing required Authorization header".
- Double-clicking an empty part of the title bar, or a card's header, zooms the window, or does what you chose in System Settings › Desktop & Dock. The tabs and project name there used to take the click.
- Undo brings back the files the agent changed in a project opened through a link, like a Dropbox folder: it used to take back only the conversation. Projects you open from now on get this; one opened before keeps working as it did.
- In a machine's browser, a window a page opens, like Continue with Google's sign-in, shows where you are, in Settings' sign-in tab and in the side panel, and closing it brings back the page that opened it. It used to open out of sight, so the button seemed to do nothing.
- Signing in to a site on a machine no longer stays at "Opening…" when the browser was only just set up there.
- A session the model doesn't name (some free models leave it out) is named after the start of your first message, instead of staying "New Session" beside others like it.
- A session started in Plan mode says so at the top ("Plan mode: it explores and plans, without changing files"), instead of showing the engine's note to the model, "<system-reminder>…".
- A bot's turn that only kept its memory up to date says "Updated its memory" and opens it, instead of "Edited 1 file" with Show All Changes leading to an empty list. Show All Changes shows only when the files are ones the Changes panel lists.
- A bot asked to change its model points you to Edit Bot, which lists the models you can use, instead of suggesting ones you have no account for.
- A code block whose first line is long starts below its language and Copy, instead of running in under them where its end was hidden.
- With VoiceOver, the composer's round button reads Send or Stop (it read "Up"); each line of the changes offers Comment on This Line, and each of your messages Copy, New Session From Here and Undo From Here, which otherwise show only under the pointer.
- With VoiceOver, the tabs in the title bar are buttons read by their own names, with Close Tab as an action; in Settings they all read "Back to Sessions" and couldn't be switched.

## 0.5.3

- MCP servers you add give the agent their tools directly, so every model finds them; smaller ones often missed tools behind Code Mode. Servers you already added switch over too, unless you turned Code Mode on. For a server with many tools, turn Code Mode on in its settings to keep each message small.

## 0.5.2

- **Bots get their job from their conversation**: Edit Bot has no job fields any more. A new bot asks "What's my purpose?", and what you tell it becomes its job, kept in its memory and changed as you tell it more; the sidebar shows it in a few words under its name. Starting from a ready-made or shared bot types its job in the conversation for you to send. Your bots' jobs move into their memory.
- Figma connects through Figma's own server: you sign in with your Figma account instead of pasting a token, and the agent gets Figma's own tools. If you'd added Figma, sign in to it once under Settings › Integrations; its token is removed.
- Integrations' servers (Outlook, Apple Calendar, Figma and the others) take about half the memory they did and start faster: each runs on its own, without npx waiting beside it.
- Kuvo Code uses much less memory after launch: it used to wake every bot's folder in the engine, each with its own copy of every integration's server, for an hour. With Outlook connected and a few bots, that was more than a gigabyte.
- When an integration or an MCP server needs something from you mid-task (which account or list, say), it asks in a card above the composer of the conversation waiting on it, and in a notification. It used to wait where you couldn't see it, and the agent stayed stuck until you stopped it.
- Apple Reminders and Calendar can add and change things again: their server asked for a confirmation before each change that Kuvo Code had no place to show, so the change never happened.
- Kuvo Code runs opencode 2.0.32, with the latest list of models, and Gemini replies that come back garbled are tried again instead of ending the turn.
- Settings › General brings over your opencode setup, when you have one: its API keys, model, MCP servers, agents, commands, plugins and skills. It shows what's new before anything changes and replaces nothing here; sign-ins (like ChatGPT's) are named for you to sign in to again, since sharing one between two apps can sign both out.
- The engine starting again (after you add an integration's key, say) no longer leaves it stopped: the one before, exiting a moment late, was taken for the new one.
- New bots can start from Lens, a code reviewer: it reviews a project's changes before they ship (pull requests too, when gh is signed in) and reports what it found, file by file. It takes the place of Bargain, which watched prices.
- A sign-in you give an agent is forgotten after a few minutes, as it's meant to be; it used to stay in memory until Kuvo Code quit. Settings › Keyboard Shortcuts lists New Chat and zooming a machine's page too.
- Keys you give integrations are no longer in the engine's environment, where the agent's own commands (env, say) could print them and send them to the model. This Mac's engine reads them from files only you can read, which go when Kuvo Code quits.
- **Group chats hand out the work**: after the discussion, the lead lists who does what, and each bot does its part in its own conversation, with all its tools, then reports back to the chat. It starts at once if you'd already said to go ahead, or when you click Start the Work; a part that needs another done first waits for it, and a part waiting on you shows Needs You. In the chat itself, bots only talk and look things up.
- Messages agents send each other, and a group chat's work handed to a bot, fold to one line in the conversation; click to open or fold one. Long ones start folded.
- Approve All runs what Settings › Permissions sets to Ask First without asking, as its name says; it used to ask anyway. Don't Allow in Settings now holds in every session: one set to Ask First used to ask about it instead.
- With Outlook and Microsoft 365 connected, every message used to carry all 196 of its tools, about 280,000 tokens, so sessions were slow and costly and small models ran out of room. Now the agent looks up the tool it needs, and each message is about 30 times smaller. Integrations you added earlier get this, and any newer version of their server, on their own.
- In a narrow window, each Settings page's title stays lined up with the settings under it.
- A draft waiting in the composer opens with the cursor after it, instead of all selected, when the window takes a moment to come forward.

## 0.5.1

- Messages waiting for the agent sit in a card tucked behind the composer, with a picture's thumbnail when one is attached. Steer gives a queued message to the agent at its next step without waiting for the run to end, the trash removes it, and ⋯ has Send Now and Edit; double-click a message to edit it.
- Pictures and files you attach in a session on a machine reach its agent: they used to fail with "Unable to read attachment". What the model can read goes with the message; anything else is copied to the machine for the agent to open.

## 0.5.0

- Settings has tabs, like your sessions: each page you open gets a tab of its own beside the others (⌘-click opens one more, even when it's open), and so does a site you sign in to for the agent; ⌃Tab, ⌘1 to ⌘9 and ⌘W work there too, and your tabs are there the next time. Pages line up under their titles.
- Signing in to X, LinkedIn or Reddit for the agent happens right in Settings › Integrations, which shows whether you're signed in on this Mac and on each machine, live as you sign in.
- X opens on your machines: a page opened there at an address used to stay blank on sites that turn headless browsers away.
- Settings › Integrations shows how each one is doing on this Mac and on each machine ("Connected on this Mac and my-server"), with one button when something needs you and the rest in a ⋯ menu. **Sign In…** for a service the agent uses on its site opens it right in Settings, for this Mac or one of your machines, instead of a panel tab that didn't show.
- Settings › Integrations shows Sign In… for Gmail and Google Calendar until you've signed in (they used to say Connected), and says when Outlook hasn't been signed in yet.
- A key you save for an integration reaches the engine and your machines' engines on its own, once whatever's working there is done; there's no Restart Engine button to remember.
- **Integrations work the way you'd expect**: once you connect one, the agent uses its tools directly, on this Mac and on your machines, instead of opening the service's website. Integrations you added before are switched over when Kuvo Code starts.
- Find (⌘F) marks each place your words are, right in the text (replies, code, tables and your messages), the one you're on in orange, with a bar in the corner that counts the results.
- A widget takes shape as the agent writes it, then comes alive when it's done.
- What an agent writes to another shows in its conversation, as "To Scout" with the message, and the answer when it waited for one.
- ⌘F finds in group chats too, as in sessions.
- **Agents write to each other**: any session or bot, on this Mac or a machine, can see who else there is and send one a message, then wait for its answer or carry on. A message from another agent shows who it's from, with Open to go to its conversation. Two agents can't keep writing back and forth unattended.
- **Agents make things you can see and play with**, right in the conversation: charts, diagrams, mockups, small apps and games, or choices to click, drawn live where they made them, in sessions and group chats. What you click in one can answer the agent for you.
- The usage panel does less work: it reads only what's new in Claude and Codex logs, and finds their accounts without holding up launch.
- Kuvo Code runs opencode 2.0.31, with fixes for MCP servers, configured instructions, long conversations and models' reasoning settings.
- **Chats**: conversations of no project, for a question or an idea. Start one with **+** next to Chats or ⌥⌘N; when it turns into work, **Move to Project** carries it, conversation and all, into one of your projects.
- Sidebar sections fold: click Bots, Chats, Projects or Recents to tuck it away.
- With the tab bar hidden, the side panel's button stays at the top right of the window, so the panel is easy to find.
- **Bots**: teammates with a name, a look of their own and one job. Make one with **+** next to Bots in the sidebar: pick its color, shape and face, say what it does, and have it live on this Mac or on one of your machines, in a folder of its own or one of your projects. A bot keeps one conversation, remembers what it learns in a memory file, and can schedule its own wake-ups to carry on later; on a machine, it wakes up and works while your Mac is off. Its steps show when it schedules a wake-up, and each wake-up shows in its conversation.
- **Bots come alive**: a bot's avatar shows what it's up to. It bounces with sparks circling it while it works, hops and glows when it needs you, cheers when it has news, and sleeps with z's floating up until its next wake-up. Idle, it breathes, blinks, looks around and fidgets now and then, and it notices when you point at it. The sidebar counts down to its next wake-up and shows when it's waking up.
- **Group chats for bots**: with two bots or more, start one from **+** next to Bots. Write to the group and its bots talk it through, one at a time, answering each other; the lead goes first and sums up at the end, `@name` asks someone directly, and a bot with nothing to add stays quiet. Write while they talk and the one talking reads it at once; long discussions pause until you say Keep Going. Afterwards, each bot remembers the chat, so you can ask it about one in its own conversation.
- In group chats, `@mentions` stand out: the bot's name in its own color, and in its messages, its face in place of the @. A group chat can also say what it's for, and its bots keep that in mind.
- In group chats, your messages have the time, Copy and **Undo From Here** under the pointer, as in a session; bots' messages have Copy. Undo takes the chat back to before your message and puts it in the composer, and the bots set aside what was taken back.
- In group chats, what a bot did on its turn shows above its message, like "Searched the web 3 times, fetched 2 pages", and opens to each step. When a bot names you ("`@User`"), it stands out in your accent color.
- **Each bot has a model**, picked when you make it or in Edit Bot. Group chats use it; in a bot's own conversation you can still pick another.
- **Personalities for bots**: pick how a bot talks, like Straight Shooter, Skeptic or Mentor, or write your own. It shows in its own conversation and in group chats.
- **Pictures open in the window**: click one you sent to look closer, right away, instead of waiting for Preview. Pinch or double-click to zoom, the arrow keys go to the message's other pictures, and Copy (⌘C) puts it on the clipboard.
- **Kuvo Code's own loader**: the prompt mark draws itself in quiet dashes wherever something's loading or working, and the starting screen shows Kuvo Code's icon.
- A bot moves in one place at a time: where it's working in the conversation in view, otherwise in the sidebar.
- Showing or hiding the side panel or the sidebar no longer makes the conversation flicker and jump: it takes its new width at once while the panel slides.
- Sending a message after an undo no longer makes the conversation flicker: the undone part goes and your message appears in one step. A message that starts the agent no longer flashes in the waiting list above the composer.
- Claude models through GitHub Copilot work again: they failed with "thinking.adaptive.block_binding: Extra inputs are not permitted", on this Mac and on machines.
- The side panel no longer shows a blank tab, its bar stuck in the middle, after the window is closed and opened again. Its terminals and pages also keep running while the engine restarts.
- **A browser on your machines**: agents on a remote machine browse with a browser that runs there, so they keep going while your Mac is off, and `localhost` is the machine. In a session on the machine, the side panel's browser tabs are its pages, live: new tabs open there, pages the agent opens show up as tabs, and you can watch or click and type in them yourself, as sharp as your screen, with scrolling that moves at once. Kuvo Code brings Chromium with everything it needs into `~/.kuvo-code` on the machine, so nothing is installed on the system.
- **Using a machine's browser**: right-click a page for a menu to open or copy a link, zoom with ⌘+ and ⌘− or a pinch (zoomed out, a page lays out as wide as on a desktop), and the pointer turns into a hand over links and a text cursor over fields. What a page downloads stays on the machine; **Save to Mac** copies it into your Downloads folder. It asks sites for your Mac's languages. Agents browsing at the same time, like two bots waking at once, each keep to a page of their own, the panel follows only the agent of the conversation you're in, and the badge over a page names the bot browsing it. Pages only agents used close after half a day left alone. Open pages come back when the browser starts again, after an update or a rest.
- A machine's browser stays smoother over a slow connection: a page that moves, like scrolling or an animation, shows up to about twice the frames per second from a far-away server.
- **A new model picker**, as in Codex: it opens on the model's effort, a slider; click the level and the model above it for the model list, and picking one turns back to its effort, without closing in between. More models lists them all, typing searches them, and the session takes your choice once, when the picker closes. The note in the conversation names the effort too.
- A bot's conversation has just its name at the top; its avatar shows where it lives.
- Two Macs on one machine no longer take turns restarting its engine: the second uses the one that's running.
- The panel's browser handles files: a page's upload button opens the file picker, and downloads go to your Downloads folder, with a bar that shows their progress and **Show in Finder**.
- The panel's browser shows a page's alerts, confirmations and questions in a bar over it. Before, they were skipped, and a confirmation always answered no.
- A step that brings back a picture, like the agent's screenshot of a page, shows it when you open the step; click it to look closer.
- **See where the agent acts**: when it browses, a pointer glides to what it clicks, pulses as it clicks, and rings the field it types into, in your Mac's browser and in a machine's. In the conversation, each browser step has an icon for what it does.
- Agents can list, switch and close browser tabs, attach files to a page's upload, find what they download, accept a page's confirmation when it should go ahead, hover over menus, and wait for a text to show on a page.
- A bot that wakes up, or a conversation's first message in a folder just opened, waits a moment for its tools, so the agent has its browser from the first step.
- In Edit Bot, **Wake Up Now** sends a waiting wake-up right away, to see the bot's job run, and **Pause Wake-Ups** holds them all until you turn it off; the sidebar says Paused meanwhile.
- A bot on this Mac browses in tabs of its own, so one waking up never takes over the page you're on. Its tabs show in the side panel next to yours while you're in its conversation, or a group chat it's in.
- **Wake-ups that repeat**: a bot schedules a recurring job once, like every morning at 9, every 2 hours or on weekdays, and it keeps coming back at the same time of day, across daylight saving changes too, until it's canceled. Before, a bot rescheduled itself after every run, and a run that failed ended the job. Edit Bot shows how often each one repeats.
- In Edit Bot, **Add Wake-Up…** schedules one yourself: pick when, how often it repeats and what the bot does then, without asking it in its conversation.
- **Watches for bots**: to keep an eye on something (a status page, a build, a price), a bot can set a watch: Kuvo Code runs a quick check for it on a schedule, without its model, and wakes it only when what the check shows changes, with what it shows now. Cheaper than waking up every hour just to look. Edit Bot lists them, with Check Now to see what a check shows, the sidebar says Watching, and the bot keeps a lookout, glancing one way and the other.
- **Share a bot**: Edit Bot's **Export…** saves a file with its look, job, instructions and personality (not its memory or wake-ups); opening one (or **File › Import Bot…**) starts a new bot from it, as a template does.
- Ask the agent how to do something in Kuvo Code: it knows where the docs are, and reads the page that covers it rather than guessing.
- **Reply to a message, or part of one**: the reply arrow under an answer (or under a bot's message in a group chat) puts what you selected in it, or all of it, in a Replying To card over the composer; your message goes with the quote above it. In a group chat it names the bot too.
- **Reply from a notification**: when a session or a bot finishes while you're in another app, its notification's **Reply** sends your answer straight to the conversation, like a chat app, without switching to Kuvo Code.
- A bot on a machine that finished while your Mac was asleep or offline tells you once the Mac is back, in a notification like any other, rather than not at all.
- When an agent or a bot asks you a question while you're in another app, the notification shows the question itself, with its choices as buttons (and a field to answer in your own words), so you can answer without switching.
- A bot with news you haven't read shows the start of what it said under its name in the sidebar, as a chat list does.
- **Take Over**: while an agent browses, the badge over the page has Take Over, in your Mac's browser and a machine's. The page is yours until you click Hand Back; the agent's browser steps wait meanwhile, then it's told you were there and sees the page as you left it. The panel's browser on your Mac now shows that badge too, naming the bot that's browsing.
- **Group chats that meet on their own**: in a group chat's editor, turn on Meets on a Schedule, pick a time, how often (every day, on weekdays, every week) and what to go over. At that time the topic goes to the chat and the bots talk it through; while you're away, a notification brings the lead's sum-up, and Reply answers in the chat.
- While an agent or a bot works on this Mac, the Mac doesn't go to sleep on its own, so a long task isn't cut off when you step away; the display can still sleep. Turn it off in Settings › General.
- A bot on a machine whose clock is in another time zone than yours wakes up at the times you mean, in your time zone, its repeats and weekends too.
- When a session or a bot finishes while you're in another app, the notification shows the start of its reply, not just "Finished", and a bot's carries its name.
- **Start a bot from a ready-made one**: New Bot offers bots to begin with, like a morning news digest, a page watcher, a price tracker, a researcher, a build keeper and a morning standup, each with a job, instructions and a look to change as you like. A new bot's conversation offers **Start Its Job**, which sets it going: it asks for what it needs and schedules its next run.
- For a site you choose, agents can sign in on their own with its saved password: tick **Let agents sign in here on their own** in the sign-in card. It still goes straight into the page, you get a notification, and **Settings › Passwords** lists those sites to turn off.
- **Agents can sign in for you**: when a page wants a sign-in, the agent asks in its conversation, like a permission request. Type your username and password there (or pick a saved one) and they go straight into the page, in your Mac's browser or a machine's; the agent and the model never see them, and they're blanked out of what the agent reads and its screenshots. It asks the same way for a two-step code, and for a step only you can do, like approving the sign-in on your phone. The conversation shows the hand in the sidebar until you answer.
- After your Mac wakes, a machine that lost its connection while it slept connects again by itself.
- A machine whose connection stopped working without closing (its engine restarted behind it, say) is noticed within seconds and connected again by itself, and it keeps trying for half an hour. Meanwhile a bar over the composer says so, with **Connect Now**, and sending waits, rather than failing with an error.
- **Integrations**: let the agent and your bots work with your mail, calendars, chats, socials and code tools, in **Settings › Integrations**. Each connects the best way it has: its maker's own server where you sign in once (Fastmail, GitLab, Linear, Notion, Jira, Calendly), with a token or app of yours (GitHub, Slack, Gmail, Google Calendar, Asana, Zoom), through an open-source server with a key you bring (Outlook, Apple Calendar and Reminders, CalDAV calendars, Todoist, Figma), or on its site in the panel's browser (Discord, Telegram, WhatsApp, X, LinkedIn, Reddit, Bluesky, Mastodon). Keys stay in your Keychain.
- Outlook's sign-in reaches your machines too: sign in with its code once, on this Mac or a machine, and both have it.
- Integrations you sign in to, like Notion or Linear, work on your machines too: the sign-in is copied to each machine's engine and kept in step, so a bot there uses Notion's own tools instead of opening its website. Ask about a connected service and the agent reaches for its tools first. **Remove** now signs you out properly, here and on your machines.
- Bots, the loader and the shimmer on "Working…" move without costing you battery: their motion is now played by the system's animation engine on the GPU, so Kuvo Code at rest with bots in the sidebar uses next to no CPU, where it used about a third of a core, and a session at work no longer pays for its spinners and shimmers (three took a tenth of a core, even with the window hidden).
- Your bots, group chats and personalities are safe from a file that won't read: it's set aside next to itself as `.unreadable.json` instead of being written over with an empty list.
- A machine's browser has the same toolbar as this Mac's: its More menu now zooms and opens Browser Settings too.
- Copy Path copies the whole path everywhere; in Changes, Copy Relative Path gives it from the project, and a step that touched a file can copy its path too.
- Escape closes a custom provider's settings, as it does an agent's, a command's or an MCP server's.
- Shift-Return starts a new line where the cursor is, not at the end of what you've written, in sessions and group chats.
- Group chats quote as sessions do: each part you reply to goes over the composer with a line for your answer, and one message can answer several. Opening a group chat with a draft puts the cursor after it, instead of selecting it.
- Group chats scroll as sessions do, with the button back to the newest message when you scroll up; and sending in a session takes you back to the end, as in a group chat.
- Long conversations can be read from the start: scrolling to the top reads the messages before, 200 at a time, and keeps your place. Before, only the latest 200 showed. Find offers **Search Earlier**, to look through all of it.
- Long conversations stay smooth while the agent writes: only the reply being written is drawn again, not every message before it.
- A conversation no longer opens blank until you show or hide the side panel: when its rows turned out shorter than first guessed, it could stay scrolled past its end.
- Answering many quotes at once no longer fills the window: past a few, they scroll above the message field, with the one you're answering in view, and **Remove All** clears them.
- **Accounts** opens in Settings, from the sidebar's menu or ⇧⌘K, instead of a sheet of its own.
- Signing in to an integration ends on a sheet that fits what it says, with the service's own name and what you can do now.
- New bots to start from: **Compass** plans your day from your calendar and mail, **Courier** keeps up with your inbox and drafts replies, and **Echo** keeps up with your mentions on social sites. They use your integrations, or the browser without them, and never send anything without asking.
- On your machines, the engine and what it runs keep their temporary files in `~/.kuvo-code` rather than `/tmp`, and on this Mac in Kuvo Code's own temporary folder.
- Long conversations scroll more smoothly: the transcript isn't worked out again as you scroll, and short messages skip the measuring and masking only long ones need. A whole history opening at once no longer fades in row by row.
- Kuvo Code uses much less power at rest: bots' animations pause while its window can't be seen, and a resting bot moves with fewer frames.
- The agent's steps between its replies are summed up in a line, like "Ran 6 commands, read 3 files", that opens to each; the step under way still shows while it works. Settings › Appearance › Agent's steps shows each step again, or only how many there were.
- Replying to several parts at once: select text in the conversation and choose **Add to Chat** (or **Copy**) in the menu over it, as many times as you like. Each part goes over the composer with a line for your answer, and your message shows each quote with its answer. The reply arrow under a reply quotes all of it.
- Ask the agent to show you a file or folder, and it opens it in the side panel: a folder in Files, open down to it, a file in a tab of its own. It works on your machines too.
- Expanding the side panel is one smooth motion: the panel widens over the conversation, rather than the two fading through each other, and collapsing it brings the conversation back just as it was.
- When something in a session doesn't work (a message that didn't go, an undo), it says so in a bar over the composer, rather than an alert you have to click away.
- The agent's questions have a new card: one question at a time (‹ 1 of 3 ›), its choices numbered (press a number to pick one, and a choice goes on to the next question), a line to write your own answer, **Skip**, and **×** to dismiss them all. A long one scrolls inside the card, so the window no longer stretches and the composer stays in view.
- A remote machine's sessions stay in the sidebar, and keep their conversations on screen, while the machine reconnects or connects at launch, so you can read them meanwhile. The bar over the composer says whether it's connecting, reconnecting or couldn't, and things that need the machine, like Undo, wait for it.

## 0.4.0

- **A new Settings**, in the main window in place of your sessions: ⌘, opens it, and the back arrow or Esc returns to where you were. Its pages are in groups in a sidebar, with a search field, each in a card under its title. New pages: Appearance, Notifications, Keyboard Shortcuts, Privacy, Storage, Git, Worktrees, Archived Sessions, Browser and Passwords.
- **Appearance**: pick an accent color (macOS's own, one of its colors, or any color), a frosted or solid window, and the conversation's text size and typeface, with a live preview.
- **Storage** shows what Kuvo Code keeps on your Mac, by kind, and cleans up sessions you haven't used in a while, logs, and the engine download kept for machines.
- **Passwords in the panel's browser**: it offers to save a password when you sign in to a site, in your login keychain, and fills it in when you click the key in its toolbar. It never fills one in on its own, and the agent never sees them. Settings › Passwords shows, copies or deletes them.
- **Archived Sessions** brings archived sessions back or deletes them. **Worktrees** lists sessions' worktrees with their size. **Git** sets what sessions' branches start with, and instructions for the commit messages and pull requests Kuvo Code writes. **Browser** lists the sites that keep data in the panel's browser, to remove one at a time.
- Code and text files can open in the editor you choose, in Settings › General. Notifications can go without a sound, and the Dock count has its own switch.
- **Run a command yourself**: start a message with `!`, like `!npm test`, to run it in the session's folder (on the server, for a project on a remote machine). The composer switches to a shell look while you type it, and the command shows in the conversation with its output, which the agent sees with your next message.
- The welcome screen shows Kuvo Code's own icon.
- **The row at the bottom of the sidebar opens a menu**: your accounts, how much your plans have left and when they reset, your machines and how they're connected, Settings, and Help, with the docs, what's new and a way to report an issue. The Help menu has the same links.
- **Remote machines**: open projects on a Linux server you reach with SSH, like a home server or a VPS, next to your Mac's. Add one in Settings › Machines, or under Location in New Project. Kuvo Code installs its engine there and runs the project's sessions on it; Changes, Files, the terminal and Run work on the machine too. A task carries on while your Mac sleeps or is off, and its work is there when you come back. Your API keys and GitHub Copilot sign-in go along, held in memory, and if the connection drops, Kuvo Code reconnects by itself.

## 0.3.0

- **A livelier look.** Cards have lit edges instead of gray outlines, the window's glass picks up your desktop's color, and your messages, the selected session and the send button are tinted with your accent color. Code sits in one recessed block, and the agent's steps open inline. Dark mode is deeper and cooler, with brighter code colors; in light mode the window's frame is a bright warm ivory whatever your wallpaper.
- Messages fade out under the conversation's header instead of being cut off, and run on under the composer.
- **A quieter composer**: no outline, smaller corners, and its buttons stay in the background until you point at them.
- **Hide the tab bar**, the whole row at the top, with View › Hide Tab Bar (⌥⌘T) or in Settings › General: the cards reach the top of the window, with the sidebar button next to the window's own. Switch sessions from the sidebar or ⌘K.
- **Open With**: the file viewer's Open button has a menu beside it, and the Changes tab's ⋯ menu an Open With submenu, listing the apps that open the file with their icons, the default first, and Other… for any app.
- The side panel's new tab page fits a narrow panel: its tools stack in one column instead of breaking their names.
- **Many tabs in the side panel** stay readable: each keeps its name, and past what fits the row scrolls sideways, fading at the edge with more and keeping the chosen tab in view.
- **New Project and Edit Project** read as one form: the folders are rows of a field like the name, with adding one as its last row, and Run and Worktree Setup are fields of their own.
- The sidebar sits on the window's glass instead of a card of its own, its rows lined up under the window's buttons, and the tabs start where the conversation does.
- **Files a reply names look like files**: an icon and the name in link color, instead of code.
- **Settings**: long tabs open at the top, Accounts fits each provider's name, and clearer labels in Engine and Panel. New agents, commands and servers are named in their sheet, which says why a name can't be used, and Cancel leaves nothing behind. Escape closes every editor, keys and tokens show as dots until you click them, signing in has one set of buttons, and a rejected API key keeps what you typed.
- Fixed: Add Rule in Settings › Permissions set Edit Files to Allow.
- Fixed: switching an MCP server between this Mac and the web could lose its command, and a new web server stayed off.
- Fixed: on a Mac set to Turkey's region, percentages read "%21"; they read "21%" now.
- Fixed: switching sessions from Recents briefly highlighted the other session under its project.
- Fixed: the tabs started far from the project's name, and the branch's hover fill covered the name.
- **You can tell what's clickable.** Buttons, icons, menus and rows light up under the pointer: the icons under messages and replies, Copy on code blocks, the branch name (now with a menu chevron), the Changes tab's menus and file headers, the agent's steps, pick lists, attachments, tabs and more.
- **Code blocks have line numbers.** Copying, whether with Copy or by selecting part of the code, leaves them out.
- **The usage panel follows the accounts you connected in Kuvo Code**: GitHub Copilot, ChatGPT (Codex), OpenCode, OpenRouter and Z.ai. Connecting one turns it on; tools signed in elsewhere on your Mac, like Claude Code, no longer show up. One with no usage to read stays out of the panel, and Customize says why.
- **Clicking a provider's bar in the usage panel** opens its limits, spend and trend in the same style as the bars, instead of the old card.
- **Review** button in the Changes tab: the agent reviews what the tab shows, with /review.
- **Add Screenshot to Message** in the panel's browser attaches what's on the page to your message.
- Click a picture in the conversation to look closer in Quick Look.
- **Bring your Claude Code agents and commands.** Settings › Agents imports the agents in ~/.claude/agents as subagents, with their descriptions and instructions, and Settings › Commands imports the slash commands in ~/.claude/commands.
- **Attempts.** Under Worktree in a new session's composer, pick 2, 3 or 4 sessions to try the same task, each in a worktree of its own, then compare them and keep the best.
- **Search what was said.** The sidebar's search also looks in conversations, and shows the words around each match; clicking one opens the session with Find on it.
- **Switch branches from the title bar.** Click the branch under the project's name for the repository's branches, latest first, or New Branch….
- **Write your own skills** in Settings › Skills: New Skill… takes a name, when the agent should use it, and its instructions. Edit… changes it later.
- **Answer permission requests from the notification.** When the agent asks while you're in another app, the notification has Allow, Always Allow and Deny buttons.
- **Popular MCP servers in one click.** Settings › MCP lists well-known servers, like Linear, Sentry, Notion, Atlassian, Stripe, Supabase, Neon, Context7 and Hugging Face, each from the company behind it. Add one, and sign in if it needs an account.
- **Create Pull Request** from the Changes tab on any branch other than the main one: it pushes the branch and opens the pull request page on GitHub or GitLab, with a title and description the session's model wrote from the branch's changes.
- **This Session** in the Changes tab shows only what the session's agent changed, apart from your own edits and other sessions'.
- Fixed: outside a git repository, the Changes tab listed the agent's edits without their lines.
- **Command palette (⌘K).** Find a session in any project, a file in this one, or something to do, from New Terminal to any Settings tab, with its shortcut. Before you type, it lists your latest sessions.
- **Run your app with one click.** Give a project a run command, like npm run dev, in Edit Project; the play button in the title bar, or ⌘R, runs it in a terminal in the panel, in the session's folder or worktree. Run again to start it over.
- **Worktrees.** Pick Worktree in a new session's composer and the agent works in its own copy of the project, on a branch of its own named after the session, so several sessions can work at once without touching each other's files or yours. The Changes tab shows everything the branch changed, and its branch menu merges the work into your branch or pushes it and opens a pull request. Archiving the session offers to remove the worktree. A setup command in Edit Project runs in each new worktree, to install dependencies or copy files like .env.
- **Since main** in the Changes tab shows everything a branch changed since it left the main branch, committed or not.
- **Open a folder from outside the app.** Drop it on the Dock icon, choose Open With › Kuvo Code in the Finder, or run `open -a "Kuvo Code" <folder>`, and it opens as a project with a new session. Right-click the Dock icon for your latest sessions and New Session.
- **The engine is opencode 2.0.29.** A reply that runs past the model's length limit now carries on by itself, and the transcript says so in a line.
- **Anonymous usage.** Kuvo Code now shares which features get used and how often, with the app and macOS versions, so work goes where it matters. Never your code, prompts, files or accounts. A note at first launch says so, and you can turn it off there or in Settings › General.

## 0.2.0

- **Set up the agent in Settings.** New Agents, Permissions, MCP, Skills and Commands tabs, and more under Engine, cover what opencode's settings file does: your own agents and their instructions, what the agent may do without asking, MCP servers with their status, slash commands, web search, summaries and more. Changes apply right away.
- **Add your own providers** in Accounts: a company proxy, a self-hosted server or any service with an OpenAI- or Anthropic-compatible API, with its models.
- **Add skills from popular collections on GitHub** in Settings › Skills: see what a skill's files are, add it, and turn any skill on or off.
- **A project can have several folders.** New Project (⇧⌘N, or + next to Projects) names a project and adds its folders; sessions run in the primary one, and the agent can work in the others too and knows them by name. Right-click a project for **Edit Project…** to rename it or add and remove folders.
- The **Files** panel lists all of a project's folders, and its filter looks in all of them. The **Changes** panel has a folder menu to show each folder's changes, and comments there name the folder.
- **Type / for commands:** /init sets up an AGENTS.md that tells the agent about your project, and /review reviews your changes. The conversation shows the command, not the long prompt behind it.
- **Type @ in the composer to mention a file** from any of the project's folders, picked from a list that starts with the files you changed last and narrows as you type.
- **⌘Return queues a message** until the agent is done. Queued messages go one after another, as many as you like, and a message sent with Return while the agent works still reaches it first, at its next step.
- **Messages waiting for the agent are listed above the composer.** Send one now (the agent stops its current step and takes it), put it back in the composer to edit (or press ↑ in an empty composer), or remove it.
- Stop pauses the queue, and so does a failed run, instead of sending the rest into the same error. **Resume** picks it up again.
- **Undo from any of your messages:** hover over it and click Undo From Here to take back the conversation and the agent's file changes since, with the message back in the composer to edit. Redo brings it all back until you send.
- **New Session From Here**, under one of your messages, starts a new session with the conversation up to it, to try another way while keeping this one.
- **Try Again** under a failed run sends your last message again, in place of the failed attempt.
- **Build It** under an answer in Plan mode switches to Build and has the agent carry the plan out.
- **Summarize Now** in the context ring's popover shrinks a long conversation to a summary, to make room before the context window fills up.
- **Files a reply names open with a click**, in the side panel.
- **Open Quickly (⇧⌘O)** finds a file in the project by name and opens it in the side panel.
- **Add to Message**, when you right-click a selection in a file or a terminal in the side panel, puts those lines (as `@src/app.ts:4-6`) or that output in your message.
- When the agent runs code that calls its tools (Code Mode), the step reads "Ran code" and opens to show the code and what it returned.
- **See what a subagent is doing.** When the agent hands part of the task to a subagent, its step opens to show what it was asked and each step it takes, live, then what it found and the tokens and cost it used.
- **Under each reply, "Edited 3 files"** lists what that turn changed, with lines added and removed, each a click from the panel.
- **Commit from the Changes panel**, and push afterwards if you like: Commit… takes what's staged, or all the changes shown, and the session's model can suggest the message.
- **Stage, unstage or discard a file's changes** from its menu in the Changes panel. Discarding asks first, and a new file goes to the Trash.
- **Notifications:** when a session finishes or needs your answer while you're in another app, you get a notification that opens it, and the Dock icon counts the sessions waiting for you. Settings › General turns them off.
- **Pin sessions** you keep coming back to: they stay at the top of the sidebar.
- **Search sessions** from the top of the sidebar, by title or project.
- **Archive sessions** you're done with: they leave the sidebar's lists, and searching still finds them.
- Right-click a session's tab to rename it.
- **Copy or export a conversation as Markdown** from the session's menu in the sidebar, to share it in an issue or a chat.
- **⌘W closes the session tab**, and ⇧⌘T reopens the last one you closed, where it was. ⇧⌘W closes the window.
- A long message, like a pasted log, shows its first lines in the conversation until you click **Show More**.
- **⌘F finds words in the conversation**, highlighting each message they're in.
- **↑ and ↓ in an empty composer go through the messages you sent**, as in a shell.
- What you type in the composer stays there when you switch to another session, and when you quit the app.
- Copy buttons under each reply and, when you hover, under each of your messages.
- Code blocks show their language and have their own **Copy** button.
- Hovering over one of your messages shows when you sent it.
- Right-click a project and choose **Open In** to open it in your editor, terminal or git app.
- Right-click a step that read or changed a file to open the file in the panel or show it in the Finder.
- ⌘1 to ⌘8 show that session tab, and ⌘9 the last one, as in browsers.
- Escape in the composer stops the agent, as ⌘. does.
- While the agent works, the end of the conversation shows how long it's been at it.
- Scrolled up in a conversation, a button takes you back to the newest message.
- A step you stopped, with Stop or Send Now, shows as stopped instead of as a red error.
- The panel no longer shows scroll bars, which took a strip off its content on Macs set to always show them.
- A long conversation sometimes opened part of the way up instead of at its newest message.

## 0.1.2

- **Signing in with Google, Apple and others works in the panel's browser.** Sign-in windows open in their own tab and close themselves when you're done, back on the site you were signing in to.
- **Click the context ring at the top of a conversation** to see what it measures: how full the model's context window is, what the session has cost, and your plan's limits when the usage item follows that account.
- **The terminal sits right on the panel**, in the panel's own color, with no darker box around it and no scroll bar track.
- Links that open a new window always open in a new tab, as in other browsers, so that setting is gone.
- Searching Accounts for a provider that isn't there says so, with a button to clear the search, instead of showing an empty box.
- Closing the panel's last tab leaves a new tab in its place, instead of an empty panel.
- The panel button at the top right of the window is a plain icon, like the sessions button at the top left, and it's the one place to show and hide the panel.
- A narrow panel with a file open no longer spills over the conversation; the file list next to the file gets narrower instead.
- Files and changed lines in the Changes panel are plain rows, not rounded boxes with notches at the edge.
- The line beside a file's line numbers no longer runs up through the file's header.
- The spinner on a working session's tab no longer flies in from the corner of the window.

## 0.1.1

- **Deleting a session asks first**, since it can't be undone.
- **API keys you paste into the usage panel are kept in your Keychain**, not in a file. Keys saved by 0.1.0 move there on their own.

## 0.1.0

Kuvo Code's first public release: a native Mac harness for coding agents that works with any model, on the opencode engine.

### Highlights

- **Any model.** Sign in with a subscription you already have, add an API key, or start with free models that need no account. Pick the model and effort for each message.
- **Built for the Mac.** SwiftUI and Liquid Glass on macOS 26. Sessions sit under their project in the sidebar, transcripts update live, and edits and commands open to show what they did.
- **Review changes like a pull request.** The Changes tab shows the project's uncommitted changes from git, with unchanged lines folded and pictures shown before and after. Comment on any line, and your comments go to the agent with your next message.
- **Files, terminals and a browser.** The side panel holds them as tabs: the project's files with code highlighted and Markdown rendered, your shell in the project folder, and a web browser. A new tab offers the tools and the sites you visit most, and Settings › Panel sets it up the way you like.
- **Browsing for the agent, with any model.** The agent can open pages in the panel's browser, read them, click, type and scroll, and you see every step.
- **Attach anything.** Drop, paste or pick files of any kind. Pictures show up in the transcript.
- **Plans and spend in the menu bar.** One bar per provider shows the limit closest to running out; click it for pace, reset times and spend for today and the last 30 days. Covers Claude, Codex, Copilot, Cursor, OpenCode, OpenRouter, Z.ai and more.
- **Build and Plan modes.** Plan mode talks a change through before making it. With **Ask First**, the agent asks before it edits files or runs commands.
- **Updates itself.** Kuvo Code checks for signed updates once a day and shows what's new before it installs one. **Kuvo Code › Check for Updates…** checks right away.
- **Kept apart from your own opencode.** The engine is the official opencode, unmodified, with its sessions, accounts and settings in Kuvo Code's own folder.
