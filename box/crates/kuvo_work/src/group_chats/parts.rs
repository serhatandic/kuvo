//! What becomes of the work a result handed out, until every part of it has ended. The leader hears
//! of a part that can't start and says what happens to it. The person hears once, at the end.
use super::{
    rules::require,
    runner::Host,
    service::GroupChats,
    *,
};
use std::time::Duration;

/// A computer that's away holds a part up for this long before the leader hears of it. A nap, a
/// restart, an update and the way to another desk are over by then, and it's short beside the hours
/// someone who handed work off stays away.
pub(super) const AWAY_FOR: u64 = 30 * 60_000;
/// It has to be away for this much longer while this computer is awake. After a night both wake at
/// once, and this one may be a moment earlier.
const SURE: Duration = Duration::from_secs(120);
/// Nobody waits for a computer longer than this.
const LOST_AFTER: u64 = 7 * 24 * 3_600_000;

impl Why {
    pub(super) fn for_good(&self) -> bool {
        !matches!(self, Self::Away(_))
    }

    /// Why whoever is called `name` doesn't do it, as a row says it. None: nothing kept it from them.
    pub(super) fn words(&self, name: &str) -> Option<String> {
        Some(match self {
            Self::Away(computer) => format!("{computer} was off"),
            Self::Left(computer) => format!("{computer} left your setup"),
            Self::Lost(computer) => format!("{computer} didn’t come back"),
            Self::Deleted => format!("{name} was deleted"),
            Self::Archived => format!("{name} was archived"),
            Self::Unable => format!("{name} couldn’t take it"),
            Self::Declined(_) => format!("{name} declined"),
            Self::Chosen => return None,
        })
    }

    /// As the leader is told of one that hasn't begun.
    fn told(&self, name: &str) -> String {
        match self {
            Self::Away(computer) => format!("{computer} is away and nobody knows for how long."),
            Self::Left(computer) => format!("{computer} is no longer one of the person’s computers."),
            Self::Lost(computer) => format!("{computer} has been away for a week."),
            Self::Deleted => format!("{name} was deleted."),
            Self::Archived => format!("{name} was archived."),
            Self::Unable => format!("{name} couldn’t be given it for half an hour, though its computer is there."),
            Self::Declined(reason) => format!("{name} doesn’t take it: {reason}"),
            Self::Chosen => String::new(),
        }
    }

    /// What its own computer said of it.
    pub(super) fn of(reason: String) -> Self {
        match reason.as_str() {
            DELETED | BOT_DELETED => Self::Deleted,
            ARCHIVED => Self::Archived,
            _ => Self::Declined(reason),
        }
    }
}

pub(crate) const DELETED: &str = "This conversation was deleted.";
pub(crate) const BOT_DELETED: &str = "This bot was deleted.";
pub(crate) const ARCHIVED: &str = "This conversation was archived.";

/// "1.2" is the second part of the first result.
fn label(result: usize, part: usize) -> String {
    format!("{}.{}", result + 1, part + 1)
}

/// What a turn about its work tells the leader: parts that can't start, or that all of it ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum News {
    Parts,
    Ended,
}

impl GroupChat {
    fn part(&self, attempt: &str) -> Option<(usize, usize)> {
        self.results.iter().enumerate().find_map(|(r, recorded)| {
            Some((r, recorded.tasks.iter().position(|t| t.attempt() == attempt)?))
        })
    }

    /// The part Kuvo calls that, "1.2".
    pub(super) fn numbered(&self, name: &str) -> Option<(usize, usize)> {
        let (r, p) = name.trim().split_once('.')?;
        let at = |n: &str| n.parse::<usize>().ok()?.checked_sub(1);
        let (r, p) = (at(r)?, at(p)?);
        (p < self.results.get(r)?.tasks.len()).then_some((r, p))
    }

    /// It can't start where it was handed to. Said again, that's nothing new.
    pub(super) fn stuck(&mut self, attempt: &str, why: Why, on_its_way: bool, since: Option<u64>) {
        let at = self.updated_at;
        let Some((r, p)) = self.part(attempt) else { return };
        let task = &mut self.results[r].tasks[p];
        // It has begun, and stays so: once per time that its computer is away.
        if task.status == TaskStatus::Started && matches!(why, Why::Away(_)) {
            if task.stuck.is_none() {
                task.stuck = Some(Stuck { why, at: since.unwrap_or(at), heard: Heard::No, on_its_way: false });
            }
            return;
        }
        let same = task.stuck.as_ref().is_some_and(|s| s.why == why && s.on_its_way == on_its_way);
        // (Whoever has it can still say no once it reads what was asked.)
        let back = task.status == TaskStatus::Started && matches!(why, Why::Declined(_));
        if task.status != TaskStatus::Pending && !back || same {
            return;
        }
        task.status = TaskStatus::Pending;
        let over = why.for_good();
        task.stuck = Some(Stuck { why, at, heard: Heard::No, on_its_way });
        if over {
            self.call_off(attempt);
        }
    }

    /// The computer that has it is there again. Its word that it began can still be on its way, or
    /// lost: that it's there with the part says so too.
    pub(super) fn back(&mut self, attempt: &str) -> Reply<()> {
        let task = self.part(attempt).map(|(r, p)| &mut self.results[r].tasks[p]).filter(|t| match t.status {
            TaskStatus::Started => true,
            TaskStatus::Pending => !t.stuck.as_ref().is_some_and(|s| matches!(s.why, Why::Declined(_))),
            _ => false,
        });
        let task = task.ok_or_else(|| GroupChatError::Refused("This part isn’t yours any more.".into()))?;
        task.stuck = None;
        if task.status == TaskStatus::Pending {
            task.status = TaskStatus::Started;
            for d in self.outbox.iter_mut().filter(|d| matches!(&d.effect, Effect::Task(id) if id == attempt)) {
                d.status = DeliveryStatus::Accepted;
            }
        }
        Ok(())
    }

    /// Whether whoever began `attempt` has to stop: the leader gave it to someone else or dropped
    /// it, or the person stopped the chat, while its computer was away.
    pub(super) fn called_off(&self, attempt: &str) -> bool {
        self.task(attempt).is_none_or(|(_, t)| t.attempt() != attempt || t.status == TaskStatus::Cancelled && t.stuck.as_ref().is_some_and(|s| !s.on_its_way))
    }

    /// Nothing starts it any more.
    fn call_off(&mut self, attempt: &str) {
        for d in &mut self.outbox {
            if matches!(&d.effect, Effect::Task(id) if id == attempt) && d.status == DeliveryStatus::Pending {
                d.status = DeliveryStatus::Failed;
            }
        }
    }

    pub(super) fn mode(&self, result: usize) -> work::Start {
        let of = |d: &&Delivery| matches!(&d.effect, Effect::Task(id) if self.part(id).is_some_and(|(r, _)| r == result)
            || self.results[result].tasks.iter().any(|t| id.starts_with(&t.id)));
        self.outbox.iter().find(of).map_or(work::Start::Automatic, work::start_mode)
    }

    /// The leader says what becomes of a part that hasn't started, or that can't go on.
    pub(super) fn decide(&mut self, host: &dyn Host, choice: HandOn) -> Reply<ToolOutcome> {
        let (r, p) = self.numbered(&choice.part).ok_or_else(|| GroupChatError::Refused("Name the part as Kuvo did, like 1.2.".into()))?;
        let task = self.results[r].tasks[p].clone();
        match task.status {
            TaskStatus::Pending => {}
            TaskStatus::Proposed => return Err(GroupChatError::Refused("The person hasn’t handed this out yet. Write another result to change it.".into())),
            TaskStatus::Started if task.stuck.is_some() => {}
            TaskStatus::Started => return Err(GroupChatError::Refused("It has begun already, so it stays where it is.".into())),
            _ => return Err(GroupChatError::Refused("This part has ended.".into())),
        }
        let stuck = task.stuck.clone();
        let gone = stuck.as_ref().filter(|s| s.why.for_good());
        if choice.choice == PartChoice::Wait {
            require(gone.is_none(), "It can’t start there any more. Give it to someone else, or drop it.")?;
            if let Some(stuck) = &mut self.results[r].tasks[p].stuck {
                stuck.heard = Heard::Yes;
            }
            return Ok(ToolOutcome::Part { part: choice.part, choice: choice.choice });
        }
        let to = match choice.choice {
            PartChoice::Give => Some(choice.to.ok_or_else(|| GroupChatError::Refused("Say who takes it over, as to.".into()))?),
            _ => None,
        };
        require(
            to.as_ref().is_none_or(|to| *to != task.assignment.member
                && self.member(to).is_some_and(|m| m.admission.status == Admission::Joined && m.unavailable.is_none())),
            "Give it to another member of this group chat, or to yourself.",
        )?;
        let attempt = task.attempt();
        let name = self.name_of(&task.assignment.member).to_owned();
        let begun = task.status == TaskStatus::Started;
        let stops = begun && host.calls_off(&self.group_chat, &attempt);
        if begun && !stops && choice.choice == PartChoice::Give {
            let computer = self.member(&task.assignment.member).and_then(|m| m.computer_name.clone()).unwrap_or_else(|| "Its computer".into());
            return Err(GroupChatError::Refused(format!(
                "{computer} has an older Kuvo that can’t be told to stop, so it would be done twice. Let it wait: it goes on once {computer} is there. Or drop it."
            )));
        }
        let declined = gone.is_some_and(|s| matches!(s.why, Why::Declined(_)));
        // (Nothing after this can refuse: it's taken back.)
        let free = begun || host.withdraw(&self.group_chat, &attempt) || declined;
        let left = !free && host.left(&self.group_chat, &attempt);
        if !free && !(choice.choice == PartChoice::Drop && (left || gone.is_some())) {
            let computer = self.member(&task.assignment.member).and_then(|m| m.computer_name.clone()).unwrap_or_else(|| "its computer".into());
            return Err(GroupChatError::Refused(match gone {
                Some(_) => format!("Its start had left before that, so {name} may have begun it. It isn’t given to anyone else. Drop it."),
                None => format!("Its start is on its way to {computer} and can’t be called back, so it would be done twice. Let it wait: it begins once {computer} is there. Or drop it."),
            }));
        }
        let leader = self.name_of(&self.leader_id()).to_owned();
        let why = stuck.map_or(Why::Chosen, |s| s.why);
        let mode = self.mode(r);
        self.call_off(&attempt);
        if let Some(to) = to {
            let text = match (to == self.leader_id(), why.words(&name)) {
                (true, why) => format!("{leader} took over {name}’s part{}.", why.map(|w| format!(": {w}")).unwrap_or_default()),
                (false, why) => format!("{leader} gave {name}’s part to {}{}.", self.name_of(&to), why.map(|w| format!(": {w}")).unwrap_or_default()),
            };
            let task = &mut self.results[r].tasks[p];
            task.status = TaskStatus::Pending;
            task.given.push(Given { member: std::mem::replace(&mut task.assignment.member, to.clone()), why });
            task.stuck = None;
            self.post(MessageKind::Notice, Some(to), text);
        } else {
            if begun {
                let how = if stops { "It stops once its computer is back." } else { "Its computer has an older Kuvo, so it may still be done there." };
                self.drop_begun(r, p, !stops, format!("{leader} dropped it after it had begun. {how}"));
            } else if left {
                self.let_go(r, p, format!("{leader} dropped it after its start had left, so it may have begun."));
            } else {
                self.give_up(r, p);
            }
            self.post(MessageKind::Notice, Some(task.assignment.member), format!("{leader} dropped {name}’s part."));
        }
        work::schedule(self, r, mode);
        Ok(ToolOutcome::Part { part: choice.part, choice: choice.choice })
    }

    fn give_up(&mut self, r: usize, p: usize) {
        let name = self.name_of(&self.results[r].tasks[p].assignment.member).to_owned();
        let task = &mut self.results[r].tasks[p];
        task.status = TaskStatus::Refused;
        task.report = task.stuck.as_ref().and_then(|s| match &s.why {
            Why::Declined(reason) => Some(reason.clone()),
            why => why.words(&name).map(|w| format!("{w}.")),
        });
    }

    /// It had begun. `may_end`: nothing stops it there, so what comes of it still counts.
    fn drop_begun(&mut self, r: usize, p: usize, may_end: bool, report: String) {
        let at = self.updated_at;
        let task = &mut self.results[r].tasks[p];
        task.status = TaskStatus::Cancelled;
        task.stuck = Some(Stuck { why: Why::Chosen, at, heard: Heard::Yes, on_its_way: may_end });
        task.report = Some(report);
    }

    /// Its start isn't sent again. If it did arrive, its row says so once that computer tells.
    fn let_go(&mut self, r: usize, p: usize, report: String) {
        let at = self.updated_at;
        let task = &mut self.results[r].tasks[p];
        task.status = TaskStatus::Cancelled;
        task.stuck = Some(Stuck { why: Why::Chosen, at, heard: Heard::Yes, on_its_way: true });
        task.report = Some(report);
    }

    /// The person stopped the chat: what hasn't started doesn't. What has goes on, and is theirs to
    /// stop where it runs, unless that computer is away: then it doesn't go on there. They see what comes of this now, so no turn begins to tell them.
    pub(super) fn stop_work(&mut self, host: &dyn Host) {
        let mut any = false;
        for r in 0..self.results.len() {
            let mut stopped = false;
            for p in 0..self.results[r].tasks.len() {
                let task = &self.results[r].tasks[p];
                let attempt = task.attempt();
                if task.status == TaskStatus::Started && task.stuck.is_some() && host.calls_off(&self.group_chat, &attempt) {
                    self.drop_begun(r, p, false, "You stopped the chat while its computer was away, after it had begun. It stops once that’s back.".into());
                    stopped = true;
                    continue;
                }
                if task.status != TaskStatus::Pending {
                    continue;
                }
                let on_its_way = !host.withdraw(&self.group_chat, &attempt);
                if on_its_way && !host.left(&self.group_chat, &attempt) {
                    continue;
                }
                self.call_off(&attempt);
                stopped = true;
                if on_its_way {
                    self.let_go(r, p, "You stopped the chat after its start had left, so it may have begun.".into());
                    continue;
                }
                let task = &mut self.results[r].tasks[p];
                task.status = TaskStatus::Cancelled;
                task.stuck = None;
                task.report = Some("You stopped the chat.".into());
            }
            any |= stopped;
            if stopped {
                // Nothing of it ran, and they know why.
                let recorded = &mut self.results[r];
                if recorded.tasks.iter().all(|t| t.status == TaskStatus::Cancelled && t.stuck.is_none()) {
                    recorded.closed = Some(Heard::Yes);
                }
                self.close(r);
            }
        }
        if any && self.state == GroupChatState::Resting {
            self.post(MessageKind::Notice, None, "You stopped the work that wasn’t under way.".into());
        }
        self.say_endings(|heard| heard != Heard::Yes);
    }

    /// Every part of that result has ended: the person is told once. Whoever they asked tells them,
    /// in its own conversation. In a chat they made themselves the leader does, there.
    pub(super) fn close(&mut self, result: usize) {
        let recorded = &self.results[result];
        if recorded.closed.is_some() || recorded.tasks.is_empty() || !recorded.tasks.iter().all(Task::ended) {
            return;
        }
        let id = recorded.result.id.clone();
        let teller = self.asked_of.clone().or_else(|| match &self.creator {
            Creator::Bot(bot) => Some(MemberId::Bot(bot.clone())),
            Creator::User => None,
        });
        self.results[result].closed = Some(if teller.is_some() { Heard::Yes } else { Heard::No });
        self.wishes_met(result);
        if let Some(member) = teller {
            self.enqueue(format!("{id}_closing"), Effect::Card { member, result: id, tell: true });
        }
    }

    /// How each part of a result ended, for whoever tells the person.
    pub(super) fn endings(&self, recorded: &Recorded) -> Vec<Ending> {
        recorded.tasks.iter().map(|t| {
            let member = self.member(&t.assignment.member);
            let mut how = match t.status {
                TaskStatus::Completed => "It’s done.".to_owned(),
                TaskStatus::Failed => format!("It began and didn’t finish.{}", t.report.as_ref().map(|r| format!(" {r}")).unwrap_or_default()),
                TaskStatus::Cancelled if t.stuck.is_some() => t.report.clone().unwrap_or_default(),
                TaskStatus::Cancelled if t.report.is_none() => "It was stopped.".into(),
                _ => format!("It never began: {}", t.report.as_deref().unwrap_or("nobody took it.")),
            };
            for given in &t.given {
                let name = self.name_of(&given.member);
                if let Some(why) = given.why.words(name) {
                    how.push_str(&format!(" {name} had it first: {why}."));
                }
            }
            Ending {
                who: self.name_of(&t.assignment.member).to_owned(),
                conversation: member.and_then(|m| m.admission.conversation.clone()),
                task: t.assignment.task.clone(),
                how,
            }
        }).collect()
    }

    /// What the leader hasn't heard of its work, as its next turn says it. None: nothing.
    pub(super) fn work_brief(&self) -> Option<(News, String)> {
        let mut lines = vec![];
        for (r, recorded) in self.results.iter().enumerate() {
            for (p, task) in recorded.tasks.iter().enumerate() {
                let Some(stuck) = task.stuck.as_ref().filter(|s| !task.ended() && s.heard != Heard::Yes) else { continue };
                let name = self.name_of(&task.assignment.member);
                let mut line = match &stuck.why {
                    Why::Away(computer) if task.status == TaskStatus::Started => {
                        let since = kuvo_store::time_labels::card_moment(stuck.at, self.updated_at, &jiff::tz::TimeZone::system()).map(|t| t.words).unwrap_or_default();
                        format!(
                            "- Part {}, {name}’s, had begun, and {computer} has been away since {since}. If it only lost its network, {name} may still be working there and even finish. Otherwise the part goes on once {computer} is back. Given to someone else or dropped, it stops there by then, but what {name} changed until then stays.",
                            label(r, p)
                        )
                    }
                    why => format!("- Part {}, {name}’s, can’t start. {}", label(r, p), why.told(name)),
                };
                let after: Vec<_> = recorded.tasks.iter().enumerate()
                    .filter(|(_, t)| t.depends_on.contains(&task.id) && t.status == TaskStatus::Pending)
                    .map(|(n, t)| format!("{} ({})", label(r, n), self.name_of(&t.assignment.member)))
                    .collect();
                if !after.is_empty() {
                    line.push_str(&format!(" Waiting for it: {}.", after.join(", ")));
                }
                if stuck.on_its_way {
                    line.push_str(" Its start had left already and can’t be called back, so it can’t go to anyone else.");
                }
                line.push_str(&format!("\n  The task: {}", task.assignment.task));
                lines.push(line);
            }
        }
        if !lines.is_empty() {
            lines.insert(0, "Work you handed out can’t start or go on. The person left it to you, so decide for each part with group_chat_part: give it to another member or do it yourself (to), let it wait if only its computer can do it, or drop it if nobody can. You’re told of this once: tell the person with group_chat_say only what they’d want to know now.".into());
            return Some((News::Parts, lines.join("\n")));
        }
        let over: Vec<_> = self.results.iter().filter(|r| r.closed.is_some_and(|h| h != Heard::Yes)).collect();
        if over.is_empty() {
            return None;
        }
        let mut text = "All the work you handed out has ended. Tell the person here with group_chat_say, once and in your own words: what was done, what wasn’t and why. Read what came of a part with read_conversation where you need to.".to_owned();
        for ending in over.iter().flat_map(|r| self.endings(r)) {
            text.push_str(&format!("\n- {} ({}): {} {}", ending.who, ending.conversation.as_deref().unwrap_or("no conversation"), ending.task, ending.how));
        }
        Some((News::Ended, text))
    }

    fn heard(&mut self, news: News, from: Heard, to: Heard) {
        for recorded in &mut self.results {
            match news {
                News::Parts => recorded.tasks.iter_mut().filter_map(|t| t.stuck.as_mut()).filter(|s| s.heard == from).for_each(|s| s.heard = to),
                News::Ended if recorded.closed == Some(from) => recorded.closed = Some(to),
                News::Ended => {}
            }
        }
    }

    /// The leader's turn about its work begins, with what `work_brief` said.
    pub(super) fn work_told(&mut self, news: News) {
        self.heard(news, Heard::No, Heard::Now);
    }

    /// That turn was taken back, so it's told again.
    pub(super) fn work_untold(&mut self) {
        self.heard(News::Parts, Heard::Now, Heard::No);
        self.heard(News::Ended, Heard::Now, Heard::No);
    }

    /// The leader wrote to the person in the turn it has for that.
    pub(super) fn work_said(&mut self) {
        self.heard(News::Ended, Heard::Now, Heard::Yes);
    }

    /// Nobody told the person how the work of these ended, so the chat itself does.
    fn say_endings(&mut self, open: impl Fn(Heard) -> bool) {
        for r in 0..self.results.len() {
            if !self.results[r].closed.is_some_and(&open) {
                continue;
            }
            self.results[r].closed = Some(Heard::Yes);
            let mut text = "All of this work has ended.".to_owned();
            for ending in self.endings(&self.results[r]) {
                let task: String = ending.task.lines().next().unwrap_or_default().chars().take(120).collect();
                text.push_str(&format!("\n{}, “{task}”: {}", ending.who, ending.how));
            }
            self.post(MessageKind::Notice, None, text);
        }
    }

    /// Whether the leader has to hear of its work and couldn't be given a turn for it.
    pub(super) fn work_waits(&self) -> bool {
        self.grant.is_none() && self.state == GroupChatState::Resting && self.work_brief().is_some()
    }

    /// Nobody waits for the leader any longer than for a computer.
    pub(super) fn waited_out(&self) -> bool {
        self.tasks().any(|t| t.status == TaskStatus::Pending && t.stuck.as_ref().is_some_and(|s| {
            s.heard == Heard::No && self.updated_at.saturating_sub(s.at) > LOST_AFTER
        }))
    }

    /// That turn ended, or nobody can have it. What the leader said nothing of waits where it still
    /// can start, and is over where it can't.
    pub(super) fn work_heard(&mut self) {
        for r in 0..self.results.len() {
            let mut ended = false;
            for p in 0..self.results[r].tasks.len() {
                let task = &self.results[r].tasks[p];
                if task.status == TaskStatus::Pending && task.stuck.as_ref().is_some_and(|s| s.why.for_good() && s.heard == Heard::Now) {
                    self.give_up(r, p);
                    ended = true;
                }
            }
            if ended {
                let mode = self.mode(r);
                work::schedule(self, r, mode);
            }
        }
        self.heard(News::Parts, Heard::Now, Heard::Yes);
        self.say_endings(|heard| heard == Heard::Now);
    }

    pub(super) fn undecided(&self) -> bool {
        self.tasks().any(|t| !t.ended() && t.stuck.as_ref().is_some_and(|s| s.heard == Heard::Now))
    }
}

/// What this computer knows of where a part would start.
enum Place {
    /// Nothing keeps it, as far as anyone knows.
    Fine,
    Away { computer: String, since: u64 },
    Gone(Why),
}

impl GroupChats {
    fn place_of(&self, group_chat: &GroupChat, id: &MemberId, sent_to: Option<&str>) -> Place {
        let view = self.0.reader.view();
        let Some(member) = group_chat.member(id) else { return Place::Fine };
        let owner = view::owner(&self.0.reader, id).ok();
        let Some(key) = sent_to.map(str::to_owned).or_else(|| owner.clone()).or_else(|| member.admission.computer.clone()) else {
            return Place::Fine;
        };
        let nowhere = view::deleted(&self.0.reader, id, &key);
        if key == self.here() {
            return if nowhere { Place::Gone(Why::Deleted) } else { Place::Fine };
        }
        let Some(peer) = view.roster.members.iter().find(|m| kuvo_wire::keys::encode(&m.key) == key) else {
            // (It can have moved on before its computer left. Then someone has it.)
            let name = member.computer_name.clone().unwrap_or_else(|| "Its computer".into());
            let gone = sent_to.is_some() || owner.is_some() || nowhere;
            return if gone { Place::Gone(Why::Left(name)) } else { Place::Fine };
        };
        if nowhere {
            return Place::Gone(Why::Deleted);
        }
        match view.away_since(&peer.key).filter(|_| view.relay_connected) {
            Some(since) => Place::Away { computer: peer.name.clone(), since: since as u64 },
            None => Place::Fine,
        }
    }

    /// Follows a part that hasn't started and tells the chat what keeps it. `sent_to`: the computer
    /// its start went to. `ready`: only where it goes keeps it now, nothing the person or the leader
    /// has to do first. Ends once it can't start there any more.
    pub(super) async fn hindered(&self, key: &GroupChatRef, attempt: &str, sent_to: Option<&str>, ready: bool) -> Reply<()> {
        let mut reader = self.0.reader.clone();
        let mut saved = self.0.actor.watch(key)?;
        let mut sure: Option<(String, tokio::time::Instant)> = None;
        // Since when nothing seemed to be in its way, and it still didn't begin.
        let mut fine: Option<tokio::time::Instant> = None;
        loop {
            let chat = saved.borrow_and_update().clone();
            // Given to someone else, dropped or begun: nothing holds it up any more.
            let Some((_, task)) = chat.task(attempt).filter(|(_, t)| t.attempt() == attempt && t.status == TaskStatus::Pending) else {
                return Ok(());
            };
            let id = task.assignment.member.clone();
            let place = self.place_of(&chat, &id, sent_to);
            let now = self.now();
            let instant = tokio::time::Instant::now();
            // A list can be a moment behind, and so can the news that a computer is back.
            let (what, why, after) = match place {
                Place::Fine => {
                    sure = None;
                    // (Off the network itself, this computer can't tell.)
                    let here = view::owner(&self.0.reader, &id).is_ok_and(|owner| owner == self.here());
                    let since = (ready && (here || reader.view().relay_connected)).then(|| fine.unwrap_or(instant));
                    fine = since;
                    let until = since.map(|since| since + Duration::from_millis(AWAY_FOR));
                    if until.is_some_and(|until| until <= instant) {
                        let on_its_way = self.left(key, attempt);
                        self.submit(key.clone(), Command::Stuck { part: attempt.to_owned(), why: Why::Unable, on_its_way, since: None }).await?;
                        return Ok(());
                    }
                    tokio::select! {
                        told = reader.changed() => told.map_err(|_| GroupChatError::Missing)?,
                        told = saved.changed() => told.map_err(|_| GroupChatError::Missing)?,
                        _ = async { if let Some(until) = until { tokio::time::sleep_until(until).await } else { std::future::pending().await } } => {}
                    }
                    continue;
                }
                Place::Gone(why) => (format!("{why:?}"), why, Duration::from_secs(30)),
                Place::Away { computer, since } => {
                    let away = now.saturating_sub(since);
                    let known = chat.task(attempt).and_then(|(_, t)| t.stuck.as_ref()).map(|s| s.why == Why::Away(computer.clone()));
                    let (due, why) = if known == Some(true) { (LOST_AFTER, Why::Lost(computer)) } else { (AWAY_FOR, Why::Away(computer)) };
                    if away < due {
                        (sure, fine) = (None, None);
                        tokio::select! {
                            told = reader.changed() => told.map_err(|_| GroupChatError::Missing)?,
                            told = saved.changed() => told.map_err(|_| GroupChatError::Missing)?,
                            _ = tokio::time::sleep(Duration::from_millis(due - away)) => {}
                        }
                        continue;
                    }
                    (format!("{why:?}"), why, SURE)
                }
            };
            fine = None;
            let since = match &sure {
                Some((same, since)) if *same == what => *since,
                _ => {
                    sure = Some((what, instant));
                    instant
                }
            };
            if instant < since + after {
                tokio::select! {
                    told = reader.changed() => told.map_err(|_| GroupChatError::Missing)?,
                    told = saved.changed() => told.map_err(|_| GroupChatError::Missing)?,
                    _ = tokio::time::sleep_until(since + after) => {}
                }
                continue;
            }
            sure = None;
            let over = why.for_good();
            // Where it went is told of, but nobody there can begin it now.
            let on_its_way = !matches!(why, Why::Deleted) && self.left(key, attempt);
            self.submit(key.clone(), Command::Stuck { part: attempt.to_owned(), why, on_its_way, since: None }).await?;
            if over {
                return Ok(());
            }
        }
    }

    /// A part that began on another computer: the chat hears once while that's away for long, and
    /// that it's back. It's over once that computer can't say any more how it went.
    pub(super) fn watch_far(&self, key: GroupChatRef, attempt: String, peer: String) {
        let weak = Arc::downgrade(&self.0);
        let mut reader = self.0.reader.clone();
        let Ok(mut saved) = self.0.actor.watch(&key) else { return };
        tokio::spawn(async move {
            // Since when it's been away for long while this computer is awake.
            let mut sure: Option<tokio::time::Instant> = None;
            loop {
                let Some(inner) = weak.upgrade() else { return };
                let chats = GroupChats(inner);
                let chat = saved.borrow_and_update().clone();
                let Some((_, task)) = chat.task(&attempt).filter(|(_, t)| t.status == TaskStatus::Started && t.attempt() == attempt) else { return };
                let mut next = Duration::from_secs(3600);
                let mut lost = None;
                match chats.place_of(&chat, &task.assignment.member, Some(&peer)) {
                    Place::Gone(why @ Why::Left(_)) => lost = Some(why),
                    Place::Away { computer, since } => {
                        let away = chats.now().saturating_sub(since);
                        if away > LOST_AFTER {
                            lost = Some(Why::Lost(computer));
                        } else if task.stuck.is_some() {
                            next = Duration::from_millis(LOST_AFTER - away + 1);
                        } else if away < AWAY_FOR {
                            sure = None;
                            next = Duration::from_millis(AWAY_FOR - away);
                        } else {
                            let now = tokio::time::Instant::now();
                            let due = *sure.get_or_insert(now) + SURE;
                            if due <= now {
                                let stuck = Command::Stuck { part: attempt.clone(), why: Why::Away(computer), on_its_way: false, since: Some(since) };
                                if chats.submit(key.clone(), stuck).await.is_ok() {
                                    continue;
                                }
                                next = SURE;
                            } else {
                                next = due - now;
                            }
                        }
                    }
                    _ => {
                        sure = None;
                        if task.stuck.is_some()
                            && chats.computer(&peer).is_ok_and(|c| c.freshness == view::Freshness::Fresh)
                            && chats.submit(key.clone(), Command::Back { part: attempt.clone() }).await.is_ok()
                        {
                            continue;
                        }
                    }
                }
                if let Some(why) = lost {
                    let mut task = task.clone();
                    task.status = TaskStatus::Failed;
                    task.stuck = None;
                    task.report = why.words("").map(|w| format!("{w}, so nobody knows how it went."));
                    let _ = chats.submit(key, Command::Task(task)).await;
                    return;
                }
                drop(chats);
                tokio::select! {
                    told = reader.changed() => if told.is_err() { return },
                    told = saved.changed() => if told.is_err() { return },
                    _ = tokio::time::sleep(next) => {}
                }
            }
        });
    }
}
