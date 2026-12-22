# Bots through agents

Any agent can read the person's bots (`bot_read`), propose a new one (`bot_propose`), change or pause
one (`bot_change`) and ask to delete one (`bot_delete`). The tools are in
`kuvo_work::work::agent_tools::bots`, what they do to a bot in `kuvo_work::bots::by_agents`.

**Making and deleting are the person's.** Both tools only write a proposal (`skills.md`, "Proposed in
a chat"). What makes or deletes is `BotProposals::apply`, reached only from the person's answer to
the card, and that route refuses agents in every approval mode. `POST kuvo/bots` and
`DELETE kuvo/bots/:id` take only the person's app and paired devices, so a command an agent runs
can't go around the card. (That tells callers apart by what they say they are. A program that says
it's the app isn't stopped by it, here or on the other routes that ask the same.)

**One Create, one bot.** A new bot's id and look are picked when it's proposed and stay with the
card. Create makes the bot with that id, or finds it there, and its first message has an id of its
own that's taken once. So an answer that was lost, or a stop halfway, is put right by pressing
Create again, however late. Proposing it again in the same conversation keeps the card and the id.

**Its work starts by itself.** The first message is its job. Its wake-ups are written as it's made,
and the message says so. Its line under Bots is the start of the real job, not the agent's summary.

**Changes happen at once, with Undo.** What it was is kept in `run/proposals/und_*.json`, and the
agent's step offers Undo. A field something else has changed since is never undone.

**On another computer** all of it goes through one peer call (`Tool::Bots`, feature
`bots.by-agents`) to the computer the bot is on, which checks models, projects and wake-ups by its
own clock. That computer trusts the one with the card for the person's yes. An older computer can't
take the call: the agent says so and points to New Bot. Deleting uses the ordinary deletion, which
waits for a computer that's away.
