//! The discussion's state machine. A turn executor owns the agent's conversation;
//! this state only decides who gets the floor and when the discussion ends.
//!
//! A message from you (a meeting starting, or Keep Going) opens one round. The bots it names go
//! first, then each member once in the chat's order, its lead first. A name with & in a member's
//! own turn gives that bot one reply (a guest, one answer); a name inside such a reply opens
//! nothing. Once everyone has had their turn the round ends and the chat waits for you. The turn
//! limit stays only as a guard.
use super::{
    rules,
    store::{Group, Kind, Message},
};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Turn {
        bot: String,
        guest_of: Option<String>,
    },
    WrapUp {
        lead: String,
    },
    Split {
        lead: String,
        message: String,
    },
    Paused,
    End,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Said,
    Passed,
    Absent,
}

#[derive(Clone, Debug)]
enum Stage {
    Talking,
    Wrapping { previous: Option<String> },
    Finished,
}

/// One round: what opened it, who has had their own turn, and who's owed a reply.
#[derive(Default)]
struct Round {
    opened: bool,
    spoken: HashSet<String>,
    /// Members named before their own turn: they go before the others.
    first: Vec<String>,
    owed: VecDeque<Owed>,
    /// What members said in their own turns, its names not yet read.
    naming: Vec<String>,
}

/// A reply a name gave: a member's, or a guest's to the message that named it.
struct Owed {
    bot: String,
    guest_of: Option<String>,
}

/// The turn given last, until it's answered.
struct Given {
    bot: String,
    round: u64,
    /// Its own turn in the round: what it says may name others.
    own: bool,
    guest: bool,
}

/// State for one discussion, not the durable chat. The latter records which
/// messages have reached each bot and is kept independently of the turn limit.
pub struct Discussion {
    epoch: u64,
    turns: usize,
    said: usize,
    absent: HashSet<String>,
    /// Guests already asked, by the message that named them.
    guests: HashSet<(String, String)>,
    resumed: bool,
    meeting: bool,
    stage: Stage,
    round: Round,
    given: Option<Given>,
    /// The last message from you whose names a round has read.
    read_to: Option<String>,
}

impl Discussion {
    pub fn new(epoch: u64, resumed: bool, meeting: bool) -> Self {
        Self {
            epoch,
            turns: 0,
            said: 0,
            absent: HashSet::new(),
            guests: HashSet::new(),
            resumed,
            meeting,
            stage: Stage::Talking,
            round: Round::default(),
            given: None,
            read_to: None,
        }
    }

    /// New user input during a discussion opens a new round, with a fresh turn allowance.
    /// Guests already answered aren't asked again for the same message.
    pub fn asked(&mut self, epoch: u64) {
        if self.epoch == epoch {
            return;
        }
        self.epoch = epoch;
        self.turns = 0;
        self.said = 0;
        self.absent.clear();
        self.resumed = false;
        self.stage = Stage::Talking;
        self.round = Round::default();
    }

    /// How the action given last went; `said` is the message it posted.
    pub fn answered(&mut self, outcome: Outcome, said: Option<&Message>) {
        self.turns += 1;
        let Some(given) = self.given.take() else {
            return;
        };
        match outcome {
            Outcome::Said => self.said += 1,
            Outcome::Absent if !given.guest => {
                self.absent.insert(given.bot);
                return;
            }
            _ => (),
        }
        // (A turn from before you wrote again names no one in the new round.)
        if given.own
            && given.round == self.epoch
            && let Some(said) = said
        {
            self.round.naming.push(said.id.clone());
        }
    }

    /// At most one action is issued per call. The next call is made after the
    /// action's result and messages have been kept.
    pub fn next(&mut self, group: &Group, all: &[Message], bots: &[(String, String)]) -> Next {
        // (A turn taken back without an answer: its bot had its own turn.)
        self.given = None;
        let lead = group
            .members
            .first()
            .filter(|lead| !self.absent.contains(*lead) && bots.iter().any(|(id, _)| id == *lead));
        match &self.stage {
            Stage::Finished => return Next::End,
            Stage::Wrapping { previous } => {
                let message = all
                    .last()
                    .filter(|m| Some(&m.id) != previous.as_ref() && m.kind == Kind::WrapUp);
                let next = lead
                    .zip(message)
                    .map(|(lead, message)| Next::Split {
                        lead: lead.clone(),
                        message: message.id.clone(),
                    })
                    .unwrap_or(Next::End);
                if let Next::Split { lead, .. } = &next {
                    self.give(lead, false, false);
                }
                self.stage = Stage::Finished;
                return next;
            }
            Stage::Talking => (),
        }
        let names: HashMap<_, _> = bots.iter().cloned().collect();
        let members: Vec<_> = group
            .members
            .iter()
            .filter(|id| names.contains_key(*id) && !self.absent.contains(*id))
            .cloned()
            .collect();
        if !self.round.opened {
            self.round.opened = true;
            // What you wrote since a round last read it (in a new discussion, your latest message
            // or the meeting) names who goes first.
            let yours = |message: &Message| {
                message.author.is_none() && matches!(message.kind, Kind::Message | Kind::Meeting)
            };
            let from = match self.read_to.as_ref() {
                Some(id) => all.iter().position(|message| &message.id == id).map(|at| at + 1),
                None => all.iter().rposition(yours),
            };
            for message in all[from.unwrap_or(all.len())..].iter().filter(|m| yours(m)) {
                self.read_names(message, all, group, &members, bots);
                self.read_to = Some(message.id.clone());
            }
        }
        for id in std::mem::take(&mut self.round.naming) {
            if let Some(message) = all.iter().find(|message| message.id == id) {
                self.read_names(message, all, group, &members, bots);
            }
        }
        let turn = self.turn(&members);
        let at_limit = turn.is_some() && self.turns >= rules::limit(group.members.len());
        if let Some((turn, own)) = turn.filter(|_| !at_limit) {
            if let Next::Turn { bot, guest_of } = &turn {
                self.give(bot, own, guest_of.is_some());
            }
            return turn;
        }
        self.stage = Stage::Finished;
        if at_limit && !self.meeting {
            return Next::Paused;
        }
        if self.said == 0 && !self.resumed {
            return Next::End;
        }
        let Some(lead) = lead else {
            return Next::End;
        };
        // A meeting, or a discussion you let go on, ends with the lead's wrap-up; a round you
        // opened ends with its last word.
        if (self.resumed || (self.meeting && self.said >= 2)) && group.members.len() >= 2 {
            self.stage = Stage::Wrapping {
                previous: all.last().map(|message| message.id.clone()),
            };
            self.give(lead, false, false);
            return Next::WrapUp { lead: lead.clone() };
        }
        if let Some(last) = all.last().filter(|message| {
            message.author.is_some() && message.kind == Kind::Message && message.report.is_none()
        }) {
            self.give(lead, false, false);
            Next::Split {
                lead: lead.clone(),
                message: last.id.clone(),
            }
        } else {
            Next::End
        }
    }

    fn give(&mut self, bot: &str, own: bool, guest: bool) {
        if own {
            self.round.spoken.insert(bot.to_owned());
        }
        self.given = Some(Given {
            bot: bot.to_owned(),
            round: self.epoch,
            own,
            guest,
        });
    }

    /// Whose turn it is: a reply owed first, then the next member yet to speak (those named
    /// first). Whether it's that member's own turn.
    fn turn(&mut self, members: &[String]) -> Option<(Next, bool)> {
        while let Some(owed) = self.round.owed.pop_front() {
            if owed.guest_of.is_some() || members.contains(&owed.bot) {
                return Some((
                    Next::Turn {
                        bot: owed.bot,
                        guest_of: owed.guest_of,
                    },
                    false,
                ));
            }
        }
        let bot = self
            .round
            .first
            .iter()
            .chain(members)
            .find(|bot| members.contains(bot) && !self.round.spoken.contains(*bot))?;
        Some((
            Next::Turn {
                bot: bot.clone(),
                guest_of: None,
            },
            true,
        ))
    }

    /// The bots `message` names: a member yet to speak goes first, one who has spoken is owed a
    /// reply, and a bot outside the chat answers once as a guest (not again where it has, after
    /// Keep Going).
    fn read_names(
        &mut self,
        message: &Message,
        all: &[Message],
        group: &Group,
        members: &[String],
        bots: &[(String, String)],
    ) {
        let author = message.author.as_deref();
        let named = rules::mentions(
            &rules::own_words(&message.text),
            members
                .iter()
                .filter(|id| Some(id.as_str()) != author)
                .filter_map(|id| bots.iter().find(|(bot, _)| bot == id))
                .map(|(id, name)| (id.as_str(), name.as_str())),
        );
        for bot in named {
            let round = &mut self.round;
            if !round.spoken.contains(&bot) {
                if !round.first.contains(&bot) {
                    round.first.push(bot);
                }
            } else if !round.owed.iter().any(|owed| owed.bot == bot) {
                round.owed.push_back(Owed {
                    bot,
                    guest_of: None,
                });
            }
        }
        let after = all
            .iter()
            .position(|each| each.id == message.id)
            .map_or(&[][..], |at| &all[at + 1..]);
        for bot in rules::guests(std::slice::from_ref(message), &group.members, bots) {
            let answered = after
                .iter()
                .any(|each| each.author.as_deref() == Some(bot.as_str()));
            if !answered && self.guests.insert((message.id.clone(), bot.clone())) {
                self.round.owed.push_back(Owed {
                    bot,
                    guest_of: Some(message.id.clone()),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn group() -> Group {
        serde_json::from_value(json!({"id":"grp_a","name":"Chat","members":["a","b"],"seats":{},"heard":{},"created":"1970-01-01T00:00:00Z"})).unwrap()
    }

    fn bots() -> Vec<(String, String)> {
        vec![
            ("a".into(), "Ada".into()),
            ("b".into(), "Ben".into()),
            ("c".into(), "Cy".into()),
        ]
    }

    fn message(id: &str, author: Option<&str>, text: &str) -> Message {
        serde_json::from_value(json!({"id":id,"author":author,"text":text,"time":"2026-10-22T08:00:00Z","kind":"message"})).unwrap()
    }

    fn turn(bot: &str) -> Next {
        Next::Turn {
            bot: bot.into(),
            guest_of: None,
        }
    }

    /// What `bot` says in its turn, kept and answered.
    fn says(discussion: &mut Discussion, all: &mut Vec<Message>, bot: &str, text: &str) {
        let said = message(&format!("gm_{}", all.len()), Some(bot), text);
        all.push(said.clone());
        discussion.answered(Outcome::Said, Some(&said));
    }

    #[test]
    fn guests_then_members_and_a_round_ends_once_each_has_spoken() {
        let (group, bots) = (group(), bots());
        let mut messages = vec![message("gm_a", None, "&Cy first")];
        let mut discussion = Discussion::new(1, false, false);
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::Turn {
                bot: "c".into(),
                guest_of: Some("gm_a".into())
            }
        );
        discussion.answered(Outcome::Passed, None);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        says(&mut discussion, &mut messages, "a", "Hello");
        assert_eq!(discussion.next(&group, &messages, &bots), turn("b"));
        discussion.answered(Outcome::Passed, None);
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::Split {
                lead: "a".into(),
                message: "gm_1".into()
            }
        );
        assert_eq!(discussion.next(&group, &messages, &bots), Next::End);
    }

    // #5289: two bots that name each other in every answer.
    #[test]
    fn a_name_gives_one_reply_and_a_name_in_that_reply_opens_nothing() {
        let (group, bots) = (group(), bots());
        let mut messages = vec![message("gm_a", None, "Is the server ready?")];
        let mut discussion = Discussion::new(1, false, false);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        says(&mut discussion, &mut messages, "a", "&Ben, can you check?");
        assert_eq!(discussion.next(&group, &messages, &bots), turn("b"));
        says(&mut discussion, &mut messages, "b", "&Ada, fine. Can you check DNS?");
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        says(&mut discussion, &mut messages, "a", "&Ben, can you check again?");
        assert!(matches!(
            discussion.next(&group, &messages, &bots),
            Next::Split { .. }
        ));
        assert_eq!(discussion.next(&group, &messages, &bots), Next::End);
    }

    #[test]
    fn the_bot_you_name_goes_first_then_the_lead() {
        let (group, bots) = (group(), bots());
        let mut messages = vec![message("gm_a", None, "&Ben, what do you think?")];
        let mut discussion = Discussion::new(1, false, false);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("b"));
        says(&mut discussion, &mut messages, "b", "It's fine.");
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        discussion.answered(Outcome::Passed, None);
        assert!(matches!(
            discussion.next(&group, &messages, &bots),
            Next::Split { .. }
        ));
    }

    #[test]
    fn a_guest_named_in_a_reply_is_not_asked() {
        let (group, bots) = (group(), bots());
        let mut messages = vec![message("gm_a", None, "Go")];
        let mut discussion = Discussion::new(1, false, false);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        discussion.answered(Outcome::Passed, None);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("b"));
        says(&mut discussion, &mut messages, "b", "&Ada?");
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        says(&mut discussion, &mut messages, "a", "Ask &Cy.");
        assert!(matches!(
            discussion.next(&group, &messages, &bots),
            Next::Split { .. }
        ));
    }

    #[test]
    fn your_message_mid_turn_opens_a_new_round_for_everyone() {
        let (group, bots) = (group(), bots());
        let mut messages = vec![message("gm_a", None, "First")];
        let mut discussion = Discussion::new(1, false, false);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        // You write while Ada answers: her answer is from before, and she hears you in her turn.
        messages.push(message("gm_b", None, "Second"));
        discussion.asked(2);
        says(&mut discussion, &mut messages, "a", "&Ben?");
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        discussion.answered(Outcome::Passed, None);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("b"));
        discussion.answered(Outcome::Passed, None);
        assert!(matches!(
            discussion.next(&group, &messages, &bots),
            Next::Split { .. }
        ));
    }

    #[test]
    fn every_message_you_send_while_a_bot_answers_is_read_for_names() {
        let (group, bots) = (group(), bots());
        let mut messages = vec![message("gm_a", None, "First")];
        let mut discussion = Discussion::new(1, false, false);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        messages.push(message("gm_b", None, "&Cy, the logs? &Ben too."));
        discussion.asked(2);
        messages.push(message("gm_c", None, "Also disk space."));
        discussion.asked(3);
        discussion.answered(Outcome::Passed, None);
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::Turn {
                bot: "c".into(),
                guest_of: Some("gm_b".into())
            }
        );
        discussion.answered(Outcome::Passed, None);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("b"));
    }

    #[test]
    fn keep_going_doesnt_ask_a_guest_that_answered_again() {
        let (group, bots) = (group(), bots());
        let messages = vec![
            message("gm_a", None, "&Cy?"),
            message("gm_b", Some("c"), "Here."),
        ];
        let mut discussion = Discussion::new(1, true, false);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
    }

    #[test]
    fn a_meeting_ends_with_its_wrap_up_and_the_guard_still_pauses() {
        let (group, bots) = (group(), bots());
        let mut messages: Vec<Message> = vec![serde_json::from_value(json!({"id":"gm_m","text":"Standup","time":"2026-10-22T08:00:00Z","kind":"meeting"})).unwrap()];
        let mut discussion = Discussion::new(1, false, true);
        assert_eq!(discussion.next(&group, &messages, &bots), turn("a"));
        says(&mut discussion, &mut messages, "a", "Done.");
        assert_eq!(discussion.next(&group, &messages, &bots), turn("b"));
        says(&mut discussion, &mut messages, "b", "Done too.");
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::WrapUp { lead: "a".into() }
        );
        // Past the guard, a round you opened pauses.
        let messages = vec![message("gm_a", None, "Go")];
        let mut discussion = Discussion::new(1, false, false);
        discussion.turns = rules::limit(2);
        assert_eq!(discussion.next(&group, &messages, &bots), Next::Paused);
    }
}
