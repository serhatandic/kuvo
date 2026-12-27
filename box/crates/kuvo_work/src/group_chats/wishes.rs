//! What the person asked a group chat for, as Kuvo itself recorded it. With it behind them, parts
//! the leader finished with `go` start by themselves, on any computer, and whoever does one reads
//! what was asked. Without it the person says yes on the card.
use super::{service::{GroupChats, digest}, *};

/// All of it goes with every part. Where it's more than this, the person is asked instead: leaving
/// some out could leave out what they don't want.
const MOST: usize = 48 * 1024;

/// What the person typed in `text`, without the parts of it they pasted (`pasted`, in UTF-8 bytes)
/// or quoted.
pub(super) fn typed(text: &str, pasted: &[(usize, usize)]) -> Option<String> {
    kuvo_engine::turn_origin::typed_words(text, pasted)
}

impl GroupChat {
    /// Kept once each, in the order they were said. One said before counts again: the turn it came
    /// from isn't over, or the bot's job or item has it work again.
    pub(super) fn wish(&mut self, wishes: Vec<Wish>) {
        for wish in wishes {
            match self.wishes.iter_mut().find(|old| old.same(&wish)) {
                Some(old) => (old.used, old.refused) = (false, false),
                None => self.wishes.push(wish),
            }
        }
    }

    /// What the person took back since is behind nothing new.
    pub(super) fn forget(&mut self, gone: &[Wish]) {
        self.wishes.retain(|wish| !gone.iter().any(|gone| gone.same(wish)));
    }

    /// The person said no to the work for all of it.
    pub(super) fn unwish(&mut self) {
        self.wishes.iter_mut().for_each(|wish| (wish.used, wish.refused) = (true, true));
    }

    /// The work of that result has ended, and with it what was asked for it, unless other work for
    /// that goes on.
    pub(super) fn wishes_met(&mut self, result: usize) {
        for met in self.results[result].wishes.clone() {
            let on = self.results.iter().any(|r| r.closed.is_none() && r.wishes.iter().any(|wish| wish.same(&met)));
            if !on && let Some(wish) = self.wishes.iter_mut().find(|wish| wish.same(&met)) {
                wish.used = true;
            }
        }
    }

    /// What's behind the work of whoever leads now. What was asked of another bot, or is that one's
    /// job, says nothing of this one's. None: there's nothing new, or too much to pass on.
    pub(super) fn wished(&self) -> Option<Vec<Wish>> {
        let wishes = self.leaders_wishes();
        (wishes.iter().any(|w| !w.used) && fits(&wishes)).then_some(wishes)
    }

    fn leaders_wishes(&self) -> Vec<Wish> {
        self.wishes.iter().filter(|w| w.bot.as_ref().is_none_or(|bot| *bot == self.leader)).cloned().collect()
    }

    /// The same where the leader says that a part comes from what they asked for: also from what
    /// other work was done for before, but never from what they said no to.
    pub(super) fn asked_before(&self) -> Option<Vec<Wish>> {
        let wishes = self.leaders_wishes();
        wishes.iter().any(|w| !w.refused).then_some(wishes)
    }
}

pub(super) fn fits(wishes: &[Wish]) -> bool {
    wishes.iter().map(|w| w.words.len()).sum::<usize>() <= MOST
}

/// `more` with those it doesn't have yet.
pub(super) fn together(wishes: &mut Vec<Wish>, more: Vec<Wish>) {
    for wish in more {
        if !wishes.iter().any(|had| had.same(&wish)) {
            wishes.push(wish);
        }
    }
}

impl GroupChats {
    /// Whether that computer passes on what the person asked for and lets its agents say no to it.
    pub(super) fn reads_wishes(&self, computer: &str) -> bool {
        self.advertises(computer, WISHES_FEATURE)
    }

    /// Whether that computer renames and deletes its group chats, and forgets others' deleted ones.
    pub(super) fn manages(&self, computer: &str) -> bool {
        self.advertises(computer, MANAGE_FEATURE)
    }

    /// Whether that computer stops a part that began there once it's called off.
    pub(super) fn calls_off(&self, computer: &str) -> bool {
        self.advertises(computer, CALL_OFF_FEATURE)
    }

    fn advertises(&self, computer: &str, feature: &str) -> bool {
        computer == self.here()
            || {
                let view = self.0.reader.view();
                view.roster.members.iter().any(|m| kuvo_wire::keys::encode(&m.key) == computer && view.advertises(&m.key, feature))
            }
    }

    /// The same for all of `wishes`: also a member's own job, or an item the leader named.
    pub(super) fn reads_all(&self, computer: &str, leader: &str, wishes: &[Wish]) -> bool {
        let named = wishes.iter().any(|w| w.named_item() || w.from == WishFrom::Job && w.bot.as_deref().is_some_and(|bot| bot != leader));
        self.reads_wishes(computer) && (!named || self.reads_from(computer))
    }

    /// Whether that computer reads what each part of a finish comes from.
    pub(super) fn reads_from(&self, computer: &str) -> bool {
        self.advertises(computer, FROM_FEATURE)
    }

    /// Whether the person wrote something the leader hasn't dealt with, in the chat or in its own
    /// conversation: they may no longer want the work.
    pub(super) async fn unheard(&self, chat: &GroupChat, task: &str) -> bool {
        let Some((recorded, _)) = chat.task(task) else { return false };
        if !chat.asked.is_empty() || chat.unheard.is_some() {
            return true;
        }
        let Ok(native) = self.native() else { return false };
        for id in [Some(chat.leader_id()), chat.asked_of.clone()].into_iter().flatten() {
            if let Some(session) = chat.member(&id).and_then(|m| m.admission.conversation.as_deref())
                && native.engine().hears_you(session, recorded.at).await
            {
                return true;
            }
        }
        false
    }

    /// Until the leader has dealt with whatever the person wrote.
    pub(super) async fn heard_out(&self, key: &GroupChatRef, task: &str) -> Reply<()> {
        loop {
            let chat = self.0.actor.watch(key)?.borrow().clone();
            if !self.unheard(&chat, task).await {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    /// Whoever got `part` doesn't do it. The leader hears why, on whichever computer it is.
    pub(super) async fn say_no(&self, part: GroupChatAssignment, reason: String) -> Reply<()> {
        rules::require(!reason.trim().is_empty() && reason.len() <= 2_000, "Say why, in a sentence or two.")?;
        rules::require(
            self.reads_wishes(&part.group_chat.host),
            "The group chat’s computer has an older Kuvo, which can’t take a no here. Do none of the work and say why as your reply.",
        )?;
        let (chat, task) = (part.group_chat.clone(), part.task.clone());
        if chat.host == self.here() {
            return self.report_task(&self.here(), &chat, &task, TaskStatus::Refused, Some(reason)).await;
        }
        // The same ID as how its turn ends, so only one of them is ever said.
        let id = self.deferred_id(&chat.host, digest(&("task-report", &part))?);
        self.enqueue(chat.host.clone(), id, MailKind::TaskReport { group_chat: chat, task, status: TaskStatus::Refused, reason: Some(reason) })
            .map_err(|error| match error {
                GroupChatError::Conflict => GroupChatError::Refused("This assignment is over.".into()),
                error => error,
            })
    }
}

/// How a part reads to whoever does it.
pub(super) fn told(part: &GroupChatAssignment) -> String {
    let task = &part.assignment.task;
    if part.asked.is_empty() {
        return format!("[Group chat assignment] {task}");
    }
    let quoted = |words: &str| words.lines().map(|line| format!("> {line}\n")).collect::<String>();
    let mut text = format!("[Group chat assignment] {task}\n\n");
    let mut group = |said: &str, of: &dyn Fn(&&AskedFor) -> bool| {
        let mut words = part.asked.iter().filter(of).map(|a| quoted(&a.words)).peekable();
        if words.peek().is_some() {
            text.push_str(&format!("{said}\n{}\n", words.collect::<Vec<_>>().join("\n")));
        }
    };
    group("This is part of what the person asked for, in their own words:", &|a| !a.job && !a.item);
    group("The job they gave the group chat’s leader, which goes no further than that bot may go alone:", &|a| a.job && !a.own);
    group("It comes from your own job:", &|a| a.own);
    group("It comes from this open Work Queue item:", &|a| a.item);
    text.push_str("Do only what belongs to that. If the task goes further than that, or you can’t take it, do none of it and say why with group_chat_decline: the leader then decides. Deleting, paying, secrets, and sending or publishing anything outside still need the person’s own yes, whatever access you have: ask them here first.");
    text
}
