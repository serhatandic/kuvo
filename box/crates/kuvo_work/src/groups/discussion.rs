//! The discussion's state machine. A turn executor owns the agent's conversation;
//! this state only decides who gets the floor and when the discussion ends.
use super::{
    rules,
    store::{Group, Kind, Message},
};
use std::collections::{HashMap, HashSet};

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

/// State for one discussion, not the durable chat. The latter records which
/// messages have reached each seat and is kept independently of the turn limit.
pub struct Discussion {
    epoch: u64,
    begun: usize,
    turns: usize,
    said: usize,
    quiet: HashSet<String>,
    absent: HashSet<String>,
    guests: HashSet<(String, String)>,
    resumed: bool,
    meeting: bool,
    stage: Stage,
}

impl Discussion {
    pub fn new(epoch: u64, begun: usize, resumed: bool, meeting: bool) -> Self {
        Self {
            epoch,
            begun,
            turns: 0,
            said: 0,
            quiet: HashSet::new(),
            absent: HashSet::new(),
            guests: HashSet::new(),
            resumed,
            meeting,
            stage: Stage::Talking,
        }
    }

    /// New user input during a discussion gives it a fresh turn allowance.
    /// Guests already answered aren't asked again for the same message.
    pub fn asked(&mut self, epoch: u64) {
        if self.epoch == epoch {
            return;
        }
        self.epoch = epoch;
        self.turns = 0;
        self.said = 0;
        self.quiet.clear();
        self.absent.clear();
        self.resumed = false;
        self.stage = Stage::Talking;
    }

    pub fn answered(&mut self, bot: &str, guest: bool, outcome: Outcome) {
        self.turns += 1;
        match outcome {
            Outcome::Said => {
                self.quiet.clear();
                self.said += 1;
            }
            Outcome::Passed if !guest => {
                self.quiet.insert(bot.into());
            }
            Outcome::Absent if !guest => {
                self.absent.insert(bot.into());
            }
            _ => (),
        }
    }

    /// At most one action is issued per call. The next call is made after the
    /// action's result and messages have been kept.
    pub fn next(&mut self, group: &Group, all: &[Message], bots: &[(String, String)]) -> Next {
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
        // A message no longer at the end may still have named a guest while a
        // member was talking. Offer that guest first.
        let named = all
            .iter()
            .skip(self.begun)
            .filter(|message| message.kind != Kind::Note)
            .find_map(|message| {
                rules::guests(std::slice::from_ref(message), &group.members, bots)
                    .into_iter()
                    .find(|bot| !self.guests.contains(&(message.id.clone(), bot.clone())))
                    .map(|bot| (message.id.clone(), bot))
            });
        let turn = if let Some((message, bot)) = named {
            self.guests.insert((message.clone(), bot.clone()));
            Some(Next::Turn {
                bot,
                guest_of: Some(message),
            })
        } else {
            rules::next_speaker(group, all, &members, &self.quiet, &names).map(|bot| Next::Turn {
                bot,
                guest_of: None,
            })
        };
        let at_limit = turn.is_some() && self.turns >= rules::limit(group.members.len());
        if let Some(turn) = turn.filter(|_| !at_limit) {
            return turn;
        }
        if at_limit && !self.meeting {
            self.stage = Stage::Finished;
            return Next::Paused;
        }
        if self.said == 0 && !self.resumed {
            self.stage = Stage::Finished;
            return Next::End;
        }
        let Some(lead) = lead else {
            self.stage = Stage::Finished;
            return Next::End;
        };
        if (self.resumed || self.said >= if self.meeting { 2 } else { 3 })
            && group.members.len() >= 2
        {
            self.stage = Stage::Wrapping {
                previous: all.last().map(|message| message.id.clone()),
            };
            return Next::WrapUp { lead: lead.clone() };
        }
        self.stage = Stage::Finished;
        if let Some(last) = all.last().filter(|message| {
            message.author.is_some() && message.kind == Kind::Message && message.report.is_none()
        }) {
            Next::Split {
                lead: lead.clone(),
                message: last.id.clone(),
            }
        } else {
            Next::End
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn guests_then_members_and_quiet_members_end_the_discussion() {
        let group: Group = serde_json::from_value(json!({"id":"grp_a","name":"Chat","members":["a","b"],"seats":{},"heard":{},"created":"1970-01-01T00:00:00Z"})).unwrap();
        let bots = vec![
            ("a".into(), "Ada".into()),
            ("b".into(), "Ben".into()),
            ("c".into(), "Cy".into()),
        ];
        let mut messages: Vec<Message> = serde_json::from_value(json!([{"id":"gm_a","text":"&Cy first","time":"2026-10-22T08:00:00Z","kind":"message"}])).unwrap();
        let mut discussion = Discussion::new(1, 0, false, false);
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::Turn {
                bot: "c".into(),
                guest_of: Some("gm_a".into())
            }
        );
        discussion.answered("c", true, Outcome::Passed);
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::Turn {
                bot: "a".into(),
                guest_of: None
            }
        );
        discussion.answered("a", false, Outcome::Said);
        messages.push(serde_json::from_value(json!({"id":"gm_b","author":"a","text":"Hello","time":"2026-10-22T08:01:00Z","kind":"message"})).unwrap());
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::Turn {
                bot: "b".into(),
                guest_of: None
            }
        );
        discussion.answered("b", false, Outcome::Passed);
        // The runner marks Ada's last heard user message as it goes to her seat.
        let mut group = group;
        group.heard.insert("a".into(), "gm_a".into());
        assert_eq!(
            discussion.next(&group, &messages, &bots),
            Next::Split {
                lead: "a".into(),
                message: "gm_b".into()
            }
        );
        assert_eq!(discussion.next(&group, &messages, &bots), Next::End);
    }
}
