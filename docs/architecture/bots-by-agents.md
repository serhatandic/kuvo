# Bots through agents

Any agent can read the person's bots (`bot_read`), propose a new one (`bot_propose`), change or pause
one (`bot_change`) and ask to delete one (`bot_delete`). The tools are in
`kuvo_work::work::agent_tools::bots`, what they do to a bot in `kuvo_work::bots::by_agents`.

**Making a bot or team.** A clear request for a new bot and its job can start it with
Undo. The conversation checks who started the turn, the person's words, permissions and whether
an earlier step brought in outside words (`kuvo_services::direct`,
[how Kuvo works](how-kuvo-works.md)). A suggestion stays an offer. Without that check, when
revising an open proposal or when an owner lacks `bots.requested`, the person still decides on a card.
Deleting a bot with `bot_delete` always asks. Only the person's answer can apply a card.

**Undo on the creation line.** `Proposals::plan_once` keeps the local plans before making anything,
keyed by conversation, message and names. Retries take those ids, the same wake-ups and the same
first messages. The line says the chat and wake-ups go too and that Kuvo asks before deleting work.
If any member has worked, been written
to or edited, or its state is uncertain, Undo brings up the usual Delete cards for the team before
anything goes. The check runs again under the bot's edit lock. Rewinding a conversation leaves
these bots in place. The person can remove them explicitly.

**When the bot runs elsewhere.** The conversation's computer vouches for the request,
including the check for outside words. It saves the request id for each remote owner before
sending anything (`Proposals::plan_with_owner`). Only live owners advertising `bots.requested`
get these calls. An older owner gets the existing proposal flow for the whole team. There
is no queue to start work when an absent computer wakes up.

The owner takes an authenticated `Tool::Bots` call from the same setup, subject to its usual
permission to take work. It records the claim under the sender, conversation and request id
in `done` (kind `owner`, one month). The digest binds the action and its input. It keeps the bot
id or both job versions before the write and the outcome before replying. On a retry, a new
transport call asks by request id. An interrupted write is checked against the owner's current
state. Only an owner that reports no previous claim needs the input again. A repeated request
with the same arguments can recover an unanswered call even after both computers restart.
Only confirmed changes get a line and Undo. The owner checks activity for Undo and rechecks
under its edit lock before removing a bot. If the person needs to decide, the usual named
Delete cards apply. Undo of a replacement checks the current job on the owner too.

`POST kuvo/bots` and
`DELETE kuvo/bots/:id` take only the person's app and paired devices, so a command an agent runs
can't go around the card. `PATCH kuvo/bots/:id` and `POST kuvo/wakes/:session/pause` take only them
too: an agent changes or pauses a bot with `bot_change`, so there's always an Undo. (That tells callers apart by what they say they are. A program that says
it's the app isn't stopped by it, here or on the other routes that ask the same.)

**One Create, one bot.** A new bot's id and look are picked when it's proposed and stay with the
card. Create makes the bot with that id, or finds it there, and its first message has an id of its
own that's taken once. So an answer that was lost, or a stop halfway, is put right by pressing
Create again, however late. That it was made is kept on its computer (`run/bots-made/<id>`) before
Create is answered, so one that moved away or was deleted since isn't made a second time. Proposing
it again in the same conversation keeps the card and the id, unless the person answered the card
while the new plan was being made (`Proposals::propose_instead`).
What the person said yes to, with what they changed on the card, is kept before anything is made
(`Answer::keep`, `accepted` in the payload). Cut short, the card is that plan, no text on it can be
changed, and only it is finished. Where it's certain that no bot was made, the card is open again.

**A new bot works with Full Access** (`Approvals::for_new_bot`), however it's made: Chief, the New Bot
page, a card, or one brought over. Making it confirms Full Access for that computer, as nothing is confirmed
for one bot alone, unless it was turned off there: then it starts as sessions do. Sessions a
bot starts have at most its own.

**The card shows all the bot will be told:** the start of its job, and for each wake-up its instruction
(`wake:<n>`), each with the rest a press away. When it starts and works and whose model it uses are a
line each, and the rest is behind Details. While its agent reads something the person wrote since, the
card `holds`: there's no Create for what may be about to change (`Engine::reads_since`). Proposed again,
it marks what's different. There's no Create either while the computer it would run on is away. A bot renamed while its deletion is asked about is named anew on the card,
and a yes given to the older name isn't taken.

**Its work starts by itself,** or once a usage limit this computer knows of ends, and the card says
which. Kuvo starts the bot with its agreed job, marked `jobStart`. Its wake-ups are written as it's made,
and the message says so. Its line under Bots is the start of the real job, not the agent's summary.

**The card then follows its first work.** `bot.json` marks a bot made from a card (`firstWork`). Its row
says how that goes (`first`, `bots::first_work`), on the person's other computers too, and the start of
its first answer is kept in `firstWork.result`, so the card doesn't change with what it says later.

**New Bot is a chat.** What's written first makes the bot, with those words as its job, and is then sent
to it as any message is (the app's composer sends it, files too, so `startJob` stays off). It needs no
name: with `bots.make.unnamed` the box calls it after its first words (`kuvo_protocol::new_bot`), marks
that name in `bot.json` (`provisionalName`), and asks it to name itself with `bot_change` for as long as
it's still called that. A box without it is sent the same first-words name by the app.

**When a team needs a card, it gets one for the whole team.** `bot_propose` takes several `bots`, kept as `members` of one proposal, each with
its own plan, id and look, and shown as a row each. A rename reserves its old row before new names
are matched. The team keeps its own creation key, separate from a deletion of any member.
The person may leave some out (`out`). Create makes
them one after another and keeps after each what came of it (`made`, or why it `failed`), so a stop
halfway or a computer that didn't answer leaves a card that says which are there, and Try Again makes
only the others. Each row stays pending until made or left out, even after a restart while its
computer is away. One of them proposed again alone changes its row and leaves the rest. A team of one
is an ordinary card.

**A suggestion is one line.** `bot_propose` with `suggest` puts no card up: its step carries an offer
(`AtOnce::show`) with Show Me and No, Thanks, and Show Me proposes the bot as it was planned. The
box decides whether it's shown: once in seven days, never while it's switched off (Settings › Sessions ›
Suggest bots), and never for what the person said no to, which the agent is told before it may ask about
something new. The computer checks each job’s first line against saved refusals even when the agent
reports a new subject. Switching suggestions off withdraws open offers. The preference and refusals
are kept with the setup’s display settings (`botSuggestions`,
`kuvo_setup::bot_suggestions`), so all their computers count together, and with the main computer away
nothing is shown.

**How a job starts.** Free text in New Bot opens the conversation. A picked suggestion
(including edits), an explicit job or a job supplied by Chief gives the bot a starting job.
The job holds ongoing responsibilities and the person's rules. A correction can be enough
to change it. Facts and know-how belong in memory. A bot can always do a one-off task for
the person, even outside its job. The narrower rule applies to work from other agents.

In `kuvo_agents`, the prompt that goes to the agent can carry a Kuvo reminder.
It never changes the chat row, the person's words for `user_request` or the standing instructions.
Every agent gets it in the same place, including on live steers. The first five messages
to a new bot without a job get a reminder until it sets one. At five it can ask once.
A bot with a starting job gets reminders for the first three messages. Count delivered
personal messages from the transcript, including steers, skipping greetings, handoffs,
wake-ups, card answers and the composed job. A revert changes that count. Chief and
bots made before this change get neither reminders nor an exception for replacements.

Compare the same conversations with `scripts/measure-bot-conversations.mjs` using the
earlier commit and `here`. It uses a real model with stand-in tools in private homes.
Review the recorded changes as well as the final jobs, including any writes to memory.

**Replacing a bot’s job** (`bots/another_job.rs`). It's another one when less
than half of the old job's words still stand in the new one beside a word they stood beside, or when it's cleared.
The computer the bot is on decides, however the change was given (whole, a passage, a line), and holds
it against the job the person last had a say in too (`jobAgreed`), so a job can't be swapped in small
steps. For a verified request the owner keeps both jobs before the write.
A bot may also rewrite its own starting job with Undo during those first three messages.
This requires its own live tool step, a personal turn, the latest message in that window and
permission for that tool. A web or connected service step keeps the card. Clearing the job,
a change from another session and all later replacements follow the usual checks. The owner
rechecks the old job under the edit lock, just as it does for an accepted card. Otherwise the answer carries
`asks`, the asker's computer puts up a card, and the yes is `replace` for the job the card showed. A bot without a job takes its first at once.
An owner without `bots.job-asks` puts any job in place, so its bots' jobs aren't changed from another computer.

The internal tool server can call `kuvo/agent-tools` before the agent's matching step reaches
the transcript. Kuvo waits for it so the step can carry Undo. A direct route request checks
the current transcript once. Without a matching step, neither a quote nor a starting job
can stand in for the person's approval of a replacement.

**Chief's role isn't its job.** The role is Kuvo's (`bots/primary.rs`): always in what Chief is told, in
this release's words, and out of reach of every tool. Its job is what the person wants on top, and their
words win. A Kuvo before 0.8.0-beta.104 reads the role in Chief's files, so they keep it: the job is written
after a text that never changes (`KEPT_ROLE`), and read without it. Only `job.rs` knows of that.

**Changes happen at once, with Undo.** A bot adding to its own job or changing part of it with `set_job`
uses the same change and Undo as `bot_change`. What it was is kept in `run/proposals/und_*.json`, and the
agent's step offers Undo, a line and an Undo for each field, so one goes back without the others. A line
says itself when something changed that field since (`ProposalKind::past`). What it was, the change, and what it is now are read and written in the bot's
one turn (`one_at_a_time`), and only the fields the agent named are kept, so nobody else's edit is
taken for the agent's. Undo checks and writes in that same turn: a field something else has changed
since is never undone. A change whose Undo can't be kept is taken back.

A look is one field for Undo. The owner merges the named parts under its edit lock.
The picker’s words supply the tool schema and the choices in `bot_read`. A look alone
waits like an edit in Bot Settings when its owner is away or lacks `bots.agent-look`.
The held edit carries the original look so the owner can check for intervening changes,
and the owner checks its permission to take work. Reading the saved look or changing it
doesn’t ask to wake a sandbox. The composed first task can’t authorize an edit.

A job is changed by a line to `add`, by a `passage` of it and its `replacement`, or whole: the passage has to be there
exactly once, else nothing changes and the agent is told why. `changed` is what changed in a few of
the agent's words, for the line in the chat. The step's record carries the whole job with what came and went
marked (`marked`, `artifacts::changes`), so an app shows it without asking. After an Undo of a job
nobody is woken (`Then::NextTurn`): the conversation keeps that it was undone, and one line about it
goes to the agent with its next message, whoever sends that (`kuvo.withNext`).

**On another computer** all of it goes through one peer call (`Tool::Bots`, feature
`bots.by-agents`) to the computer the bot is on, which checks models, projects and wake-ups by its
own clock. That computer trusts the one with the card for the person's yes. An older computer can't
take the call. The agent points to New Bot. Delete on a card waits for the owner to advertise
`bots.delete-named`. Once available, a press sends the approved name to the owner, which checks it
under the bot’s edit lock. A rename leaves the card open for another answer. Delete in Bot Settings
can still queue a deletion while that computer is away.
