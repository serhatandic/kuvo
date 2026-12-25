//! What a group chat itself asks the person: the questions a result leaves to them, then
//! handing out its work. Both are read from the results, so an answer given anywhere
//! settles them everywhere, and a chat at rest asks without anyone's turn standing still.
use super::{rules::require, runner::Host, *};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) enum Waits<'a> {
    Question(&'a Recorded, usize),
    Work(&'a Recorded),
}

impl Waits<'_> {
    pub(super) fn id(&self) -> String {
        match self {
            Self::Question(r, n) => format!("question:{}:{n}", r.result.id),
            Self::Work(r) => split_id(&r.result.id),
        }
    }
}

fn settled() -> GroupChatError {
    GroupChatError::Refused("This has been answered already.".into())
}

/// Names as a sentence has them: "Mira, Scout and Ben".
pub(super) fn joined(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn split_id(result: &str) -> String {
    format!("split:{result}")
}

/// The result whose work the ask `id` hands out.
pub(super) fn split_of(id: &str) -> Option<&str> {
    id.strip_prefix("split:")
}

/// A later result that names the same point says how it stands now.
pub(super) fn later<'a>(chat: &'a GroupChat, index: usize, point: &str) -> Option<&'a Recorded> {
    chat.results[index + 1..].iter().rev().find(|r| {
        r.result.decided.iter().any(|d| d.point == point) || r.result.open.iter().any(|o| o.point == point)
    })
}

pub(super) fn waiting(chat: &GroupChat) -> Vec<Waits<'_>> {
    let mut all = vec![];
    for (i, r) in chat.results.iter().enumerate() {
        for (n, open) in r.result.open.iter().enumerate() {
            if open.for_you && !r.answers.iter().any(|a| a.question == n) && later(chat, i, &open.point).is_none() {
                all.push(Waits::Question(r, n));
            }
        }
    }
    // Only the newest split counts: the leader gives another when an answer changes it.
    if let Some(r) = chat.results.iter().rfind(|r| !r.tasks.is_empty())
        && !r.result.fallback
        && !r.aside
        && r.tasks.iter().all(|t| t.status == TaskStatus::Proposed)
    {
        let first = r.result.open.iter().enumerate().filter(|(_, o)| o.for_you && o.before_work);
        let held = first.clone().any(|(n, _)| all.iter().any(|w| matches!(w, Waits::Question(q, m) if q.result.id == r.result.id && *m == n)));
        // The answer went to the leader, who may still change who does what: until it has dealt
        // with it, or with the points it made of it.
        let answers = |m: &Message| first.clone().any(|(n, o)| m.answers.as_ref() == Some(&o.question) && r.answers.iter().any(|a| a.question == n));
        let hears = chat.state != GroupChatState::Resting
            && (chat.asked.iter().any(|a| chat.messages.iter().any(|m| m.sequence == a.message && answers(m)))
                || chat.messages.iter().filter(|m| answers(m)).any(|m| {
                    chat.agenda.iter().any(|p| p.recorded.is_none() && p.scope_message.is_none_or(|of| of == m.sequence))
                }));
        if !held && !hears {
            all.push(Waits::Work(r));
        }
    }
    all
}

/// As a conversation's asks are said (`sessions.asks`), and a card draws them.
pub(super) fn cards(chat: &GroupChat) -> Vec<Value> {
    let name = |id: &MemberId| chat.member(id).map_or_else(|| "A member".into(), |m| m.name.clone());
    waiting(chat)
        .iter()
        .map(|ask| {
            let (Waits::Question(r, _) | Waits::Work(r)) = ask;
            let leader = name(&MemberId::Bot(r.leader.clone()));
            let mut shown = json!({"waits":true,"at":r.at,"from":{"name":leader,"bot":r.leader}});
            let mut card = json!({"id":ask.id(),"session":chat.group_chat.id,"posted":true});
            match ask {
                Waits::Question(r, n) => {
                    let open = &r.result.open[*n];
                    let options: Vec<_> = open.suggestions.iter().map(|s| {
                        let mut option = json!({"value":s.text,"label":s.text});
                        if let Some(by) = &s.by {
                            option["description"] = format!("{} suggests it", name(by)).into();
                        }
                        option
                    }).collect();
                    shown["title"] = open.question.clone().into();
                    shown["line"] = format!("{leader} asks").into();
                    shown["about"] = "question".into();
                    shown["yes"] = "Answer".into();
                    shown["no"] = "Skip".into();
                    if !options.is_empty() {
                        shown["note"] = "Press one to answer.".into();
                    }
                    card["kind"] = "question".into();
                    card["questions"] = json!([{"key":"answer","question":open.question,"options":options,
                        "multiple":false,"custom":true,"required":true}]);
                }
                Waits::Work(r) => {
                    let line = format!("{leader} leads {}", chat.name);
                    let changes: Vec<_> = r.tasks.iter().map(|t| {
                        let mut part = json!({"key":t.id,"title":name(&t.assignment.member),"style":"line",
                            "now":t.assignment.task,"editable":false});
                        if let MemberId::Bot(bot) = &t.assignment.member {
                            part["bot"] = bot.clone().into();
                        }
                        let after: Vec<_> = t.assignment.depends_on.iter().map(name).collect();
                        if !after.is_empty() {
                            part["small"] = format!("After {}", joined(&after)).into();
                        }
                        part
                    }).collect();
                    shown["title"] = "Hand out the work?".into();
                    shown["line"] = line.clone().into();
                    shown["about"] = "split".into();
                    shown["note"] = "To change it, say so below.".into();
                    shown["yes"] = "Hand Out".into();
                    shown["no"] = "Not Now".into();
                    card["kind"] = "other".into();
                    card["message"] = line.clone().into();
                    card["dismiss"] = false.into();
                    card["proposal"] = json!({"kind":"split","version":r.result.id,"line":line,"accept":"Hand Out",
                        "reject":"Not Now","destructive":false,"changes":changes});
                }
            }
            card["title"] = shown["title"].clone();
            card["shown"] = shown;
            card
        })
        .collect()
}

/// An ask as the bell tells of it. It opens the chat, where its card answers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenAsk {
    pub group_chat: GroupChatRef,
    pub id: String,
    pub at: u64,
    pub chat: String,
    pub words: String,
    /// Handing out work, which it doesn't do without you. Otherwise a question.
    pub work: bool,
}

/// What the chats kept on this computer ask the person now. The box's one list of open asks reads
/// it, so an answer given anywhere takes it off every bell.
#[derive(Clone)]
pub struct OpenAsks(Arc<watch::Sender<Arc<BTreeMap<GroupChatRef, Vec<OpenAsk>>>>>);

impl Default for OpenAsks {
    fn default() -> Self {
        Self(Arc::new(watch::channel(Arc::default()).0))
    }
}

impl OpenAsks {
    pub fn waiting(&self) -> watch::Receiver<Arc<BTreeMap<GroupChatRef, Vec<OpenAsk>>>> {
        self.0.subscribe()
    }

    /// `chat` as it is now.
    pub fn follow(&self, chat: &GroupChat) {
        let open: Vec<_> = waiting(chat).iter().map(|ask| {
            let (Waits::Question(r, _) | Waits::Work(r)) = ask;
            let leader = chat.member(&MemberId::Bot(r.leader.clone())).map_or("A member", |m| &m.name);
            OpenAsk {
                group_chat: chat.group_chat.clone(),
                id: ask.id(),
                at: r.at,
                chat: chat.name.clone(),
                words: match ask {
                    Waits::Question(r, n) => format!("{leader} asks: {}", r.result.open[*n].question),
                    Waits::Work(_) => format!("{leader} asks to hand out the work."),
                },
                work: matches!(ask, Waits::Work(_)),
            }
        }).collect();
        self.0.send_if_modified(|all| {
            if all.get(&chat.group_chat).map_or(open.is_empty(), |old| *old == open) {
                return false;
            }
            let all = Arc::make_mut(all);
            if open.is_empty() {
                all.remove(&chat.group_chat);
            } else {
                all.insert(chat.group_chat.clone(), open);
            }
            true
        });
    }
}

impl GroupChat {
    /// The person's answer, from wherever they gave it. Settled meanwhile: there's nothing to answer.
    pub(super) fn answer(&mut self, host: &dyn Host, ask: &str, yes: bool, text: Option<String>) -> Reply<Option<u64>> {
        let open = waiting(self);
        // The person handed it out in the version before, and it only arrives now: a chat that
        // version closed shows no card for its work, but this is their answer to it.
        let earlier = || {
            let r = self.recorded(split_of(ask)?)?;
            let untouched = self.rest.as_ref().is_some_and(|rest| rest.reason == RestReason::Earlier)
                && r.tasks.iter().all(|t| t.status == TaskStatus::Proposed);
            (yes && untouched).then_some(Waits::Work(r))
        };
        let (id, question) = match open.into_iter().find(|w| w.id() == ask).or_else(earlier).ok_or_else(settled)? {
            Waits::Question(r, n) => (r.result.id.clone(), Some((n, r.result.open[n].question.clone()))),
            Waits::Work(r) => (r.result.id.clone(), None),
        };
        let at = self.updated_at;
        let recorded = self.results.iter_mut().find(|r| r.result.id == id).ok_or(GroupChatError::Missing)?;
        match question {
            Some((question, words)) => {
                let text = yes.then(|| text.unwrap_or_default().trim().to_owned());
                require(text.as_ref().is_none_or(|t| !t.is_empty()), "Write an answer first.")?;
                recorded.answers.push(Answered { question, text: text.clone(), at });
                let Some(text) = text else { return Ok(None) };
                // It's something the person said: the leader hears it like any other message.
                let sequence = self.send(host, text, vec![], vec![])?;
                self.messages.last_mut().expect("sent").answers = Some(words);
                Ok(Some(sequence))
            }
            None if yes => {
                self.forget(&host.gone(&self.group_chat));
                work::start(self, host, &id, work::Start::User)?;
                self.post(MessageKind::Notice, None, "You handed out the work.".into());
                Ok(None)
            }
            None => {
                recorded.aside = true;
                self.unwish();
                Ok(None)
            }
        }
    }
}
