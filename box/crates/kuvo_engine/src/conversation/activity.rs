//! What a running turn is doing right now, for the one line under its conversation: what its step does
//! ("Running the tests"), what kind of work that is, how long it has been, and how many steps the
//! turn has taken. Only from what its agent said it began and ended, never guessed from
//! how long something takes. The words of a step are [`live_words`](super::live_words)'s.
//!
//! What a turn does changes far faster than anyone reads, so when the line may change is decided
//! here too, once for every client ([`pace`]). Something is said only while a turn runs, and a
//! conversation on another computer is only heard while somebody follows it.

mod evidence;
mod pace;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use kuvo_os::timer_fires::{self, Timer};
use serde_json::{Value, json};
use tokio::{sync::{broadcast, watch}, time::Instant};

use crate::{AgentAsk, AgentSessionSource, NotHeard};
use evidence::{Asks, Evidence};
pub(super) use evidence::Failed;
use pace::{Line, Look, Pace};
use super::live_words::{Kind, Work};

/// The event a change of the line is told as: `sessionID`, and `activity` as [`Said`] is written
/// (`null`: what it's doing isn't known, as when events were missed).
pub const EVENT: &str = "session.activity.updated";
/// How long without a word before the line says so.
const QUIET: Duration = Duration::from_secs(120);
const MINUTE: Duration = Duration::from_secs(60);

/// The line as it was last said, with the higher `order` the newer.
#[derive(Clone, Debug, PartialEq)]
struct Said {
    prompt: Option<Arc<str>>,
    line: Line,
    agent: Option<&'static str>,
    /// The steps the turn has finished; none where its start wasn't heard.
    steps: Option<u32>,
    /// A bot is at it by itself: the person waits for nothing it says. And why it is.
    unasked: bool,
    why: Option<Arc<str>>,
    order: u64,
}

impl Said {
    /// (`elapsed`, not a time of day: two computers' clocks differ. `order` only tells which of
    /// two is the newer, as when a conversation is read while its events come.)
    fn json(&self, now: Instant) -> Value {
        let Line { step, verb, object, running, phase, look, kind, timed, nods, .. } = &self.line;
        let mut line = json!({ "step": step, "running": running, "look": look.word(), "nods": nods });
        // (What a face does beside where it looks, only where the look doesn't say it.)
        let kind = kind.word().filter(|_| *look == Look::Work || *kind == Kind::Ok);
        for (key, words) in [("verb", Some(verb.as_str())), ("object", Some(object)), ("kind", kind)] {
            if let Some(words) = words.filter(|words| !words.is_empty()) {
                line[key] = json!(words);
            }
        }
        if self.line.failing {
            line["failing"] = json!(true);
        }
        let elapsed = timed.as_ref().map(|timed| {
            let elapsed = now.saturating_duration_since(timed.since).as_millis() as u64;
            line["timed"] = json!("{}");
            line["from"] = json!(timed.from.as_millis() as u64);
            line["elapsed"] = json!(elapsed);
            elapsed
        });
        let mut said = json!({ "phase": phase, "mark": self.mark(), "title": self.title(), "order": self.order, "line": line });
        if let Some(elapsed) = elapsed {
            said["elapsed"] = json!(elapsed);
        }
        if let Some(steps) = self.steps {
            said["steps"] = json!(steps);
        }
        if self.unasked {
            said["unasked"] = json!(true);
        }
        said
    }

    /// COMPAT(2027-06-23): The line as one sentence and one of six marks, for apps from before
    /// `line`. Goes when all supported peers, clients and rollback releases use the replacement.
    fn title(&self) -> String {
        let Line { verb, object, phase, .. } = &self.line;
        if *phase == "quiet" {
            return format!("No word from {} {object}", self.agent.unwrap_or("the agent"));
        }
        format!("{verb} {object}").trim().to_owned()
    }

    fn mark(&self) -> &'static str {
        match (self.line.look, self.line.kind) {
            (Look::You, _) => "you",
            (Look::Shut, _) => "none",
            (Look::Start | Look::Think, _) => "think",
            (_, Kind::Reading | Kind::Searching | Kind::Web) => "look",
            (_, Kind::Waiting) => "other",
            _ => "make",
        }
    }
}

/// One running turn.
struct Turn {
    prompt: Option<Arc<str>>,
    evidence: Evidence,
    pace: Pace,
    /// A bot's, and one it's at by itself.
    bot: bool,
    unasked: bool,
    why: Option<Arc<str>>,
    said: Option<Said>,
}

impl Turn {
    /// `whole`: heard from its start, so its steps can be counted.
    fn new(whole: bool, now: Instant) -> Self {
        Self { prompt: None, pace: Pace::default(), evidence: Evidence::new(whole, now), bot: false, unasked: false, why: None, said: None }
    }

    /// The agent read a message partway: what it does from here on is a turn of its own in the
    /// conversation, and no word, step or nod from before belongs to it.
    fn begins_anew(&mut self, now: Instant) {
        let mut evidence = Evidence::new(true, now);
        (evidence.agent, evidence.asks) = (self.evidence.agent, self.evidence.asks);
        (self.evidence, self.pace) = (evidence, Pace::default());
    }

    /// What's to be told now, if anything is.
    fn step(&mut self, now: Instant) -> Option<Value> {
        self.pace.step(&mut self.evidence, now);
        let line = self.pace.line(&self.evidence, now);
        let steps = self.evidence.whole.then_some(line.steps);
        let mut next = Said { prompt: self.prompt.clone(), line, agent: self.evidence.agent, steps, unasked: self.unasked, why: self.why.clone(), order: self.said.as_ref().map_or(0, |said| said.order) };
        if self.said.as_ref() == Some(&next) {
            return None;
        }
        // (By the clock, so it goes on going up after Kuvo starts again.)
        next.order = crate::disk::now().max(next.order + 1);
        let said = next.json(now);
        self.said = Some(next);
        Some(said)
    }

    /// When something may be to tell with nothing new heard.
    fn next(&self, now: Instant) -> Option<Instant> {
        [self.pace.due(&self.evidence), self.evidence.due(now)].into_iter().flatten().min()
    }
}

/// Whether the steps before a message are a turn of their own in the conversation, as the app shows
/// it: someone wrote it, or it's a card there. (A note only the agent sees changes nothing.)
fn ends_the_steps_before(row: &Value) -> bool {
    let kuvo = &row["metadata"]["kuvo"];
    let note = &kuvo["note"];
    row["type"] == "user" && kuvo["proposal"].is_null()
        && (note.is_null() || note["from"] == "Its sessions" || !kuvo["parts"]["mail"].is_null() || !kuvo["wake"].is_null()
            || kuvo_store::message_origin::persons_word(row))
}

/// The running turns, as their events, their asks and what they left running say.
#[derive(Default)]
struct Turns(HashMap<String, Turn>);

impl Turns {
    fn hear(&mut self, session: &str, kind: &str, data: &Value, now: Instant) {
        match kind {
            "session.execution.started" => {
                let prompt = data["turn"].as_str().filter(|id| !id.is_empty()).map(Arc::<str>::from);
                if let Some(turn) = self.0.get_mut(session).filter(|turn| turn.prompt == prompt) {
                    turn.evidence.restart(now);
                } else {
                    // No word or nod from a previous turn belongs to the new prompt.
                    let mut turn = Turn::new(true, now);
                    if let Some(previous) = self.0.get(session) {
                        turn.evidence.agent = previous.evidence.agent;
                        turn.evidence.asks = previous.evidence.asks;
                        turn.bot = previous.bot;
                    }
                    turn.prompt = prompt;
                    self.0.insert(session.to_owned(), turn);
                }
            }
            "session.inbox.delivered" => {
                if let Some(turn) = self.0.get_mut(session)
                    && data["inboxID"].as_str() != turn.prompt.as_deref()
                    && ends_the_steps_before(&data["message"])
                {
                    turn.begins_anew(now);
                }
                if let Some(turn) = self.0.get_mut(session)
                    && let Some(prompt) = turn.prompt.as_deref()
                    && data["inboxID"] != prompt && data["message"]["metadata"]["kuvo"]["questionAnswer"]["turn"] != prompt
                {
                    turn.prompt = None;
                }
            }
            "session.execution.interrupted" if data["reason"] == "superseded" => {
                if let Some(turn) = self.0.get_mut(session) {
                    turn.prompt = None;
                }
            }
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" | "session.deleted" => {
                self.0.remove(session);
            }
            _ if self.0.contains_key(session) || Evidence::of_a_turn(kind) => {
                self.0.entry(session.to_owned()).or_insert_with(|| Turn::new(false, now)).evidence.hear(kind, data, now);
            }
            _ => {}
        }
    }

    /// Those with a question or an approval the turn stands still for.
    fn asks(&mut self, asks: &[crate::AgentWaiting], now: Instant) {
        for (id, turn) in &mut self.0 {
            turn.evidence.asks(stands_still(asks, id), now);
        }
    }

    fn next(&self, now: Instant) -> Option<Instant> {
        self.0.values().filter_map(|turn| turn.next(now)).min()
    }
}

/// What `session`'s turn stands still for: the last of what it asks.
fn stands_still(asks: &[crate::AgentWaiting], session: &str) -> Option<Asks> {
    asks.iter().rev().filter(|ask| ask.session == session).find_map(|ask| match ask.ask {
        AgentAsk::PostedQuestion => None,
        AgentAsk::Permission { .. } => Some(Asks::Ok),
        AgentAsk::Question => Some(Asks::Answer),
    })
}

/// The line of every running turn here, and its changes as they're told.
#[derive(Clone)]
pub(crate) struct Activities {
    now: Arc<Mutex<HashMap<String, Said>>>,
    changes: broadcast::Sender<(String, Value)>,
    /// Counts each time why a bot works by itself became known or stopped being so, in a turn that
    /// goes on. (A turn's end changes the session list anyway.)
    whys: watch::Sender<u64>,
}

impl Default for Activities {
    fn default() -> Self {
        Self { now: Default::default(), changes: broadcast::channel(256).0, whys: watch::Sender::new(0) }
    }
}

/// A group can see the kind of work on its own prompt, or only that the speaker is busy.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupActivity {
    Unknown,
    Busy,
    Answers(Value),
}

impl Activities {
    fn group(&self, session: &str, prompt: &str) -> GroupActivity {
        let kept = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(said) = kept.get(session) else { return GroupActivity::Unknown };
        let Some(id) = &said.prompt else { return GroupActivity::Unknown };
        if id.as_ref() != prompt {
            return GroupActivity::Busy;
        }
        said.public()
    }
}

impl Said {
    /// As a group reads it: the kind of work alone.
    fn public(&self) -> GroupActivity {
        let Work(verb, object) = self.line.group;
        // (Of silence, how long it has been is nobody's secret.)
        let object = if self.line.look == Look::Shut { self.line.object.clone() } else { object.into() };
        let line = Line { step: "group".into(), verb: verb.into(), object, ..self.line.clone() };
        let public = Said { prompt: None, line, steps: None, agent: None, unasked: false, why: None, order: self.order };
        GroupActivity::Answers(public.json(Instant::now()))
    }
}

impl GroupActivity {
    /// What's known of a turn without its steps: that it stands still for the person's answer, or
    /// only that it goes on.
    pub fn known(asks: bool) -> Self {
        Self::stands(asks.then_some(Asks::Answer))
    }

    fn stands(asks: Option<Asks>) -> Self {
        let now = Instant::now();
        let mut evidence = Evidence::new(false, now);
        evidence.asks(asks, now);
        let mut line = Pace::default().line(&evidence, now);
        if asks.is_none() {
            line = Line { group: Work::default(), look: Look::Work, kind: Kind::Working, timed: None, ..line };
        }
        Said { prompt: None, line, steps: None, agent: None, unasked: false, why: None, order: 0 }.public()
    }
}

impl Activities {
    fn tell(&self, turns: &mut Turns, streamed: impl Fn(&str) -> Option<Duration>, now: Instant) {
        let mut kept = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|id, _| {
            let running = turns.0.contains_key(id);
            if !running {
                let _ = self.changes.send((id.clone(), Value::Null));
            }
            running
        });
        let mut other = false;
        for (id, turn) in &mut turns.0 {
            // (Only asked for as its silence is to be said.)
            if turn.evidence.quiet(now).is_some() && let Some(ago) = streamed(id) {
                turn.evidence.streamed(ago, now);
            }
            if let Some(said) = turn.step(now) {
                if let Some(line) = &turn.said {
                    let was = kept.insert(id.clone(), line.clone()).and_then(|was| was.why);
                    other |= was != line.why;
                }
                let _ = self.changes.send((id.clone(), said));
            }
        }
        drop(kept);
        if other {
            self.whys.send_modify(|count| *count += 1);
        }
    }

    /// What's running isn't known until its next events.
    fn missed(&self, turns: &mut Turns) {
        turns.0.clear();
        let mut kept = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        for (id, _) in kept.drain() {
            let _ = self.changes.send((id, Value::Null));
        }
    }

    /// Follows the agents' events for as long as they come.
    pub(crate) fn follow(&self, source: &Arc<dyn AgentSessionSource>, mut events: crate::AgentEvents) {
        let (lines, mut asks, mut left) = (self.clone(), source.waiting(), source.left_running_changes());
        // (The source is kept by the engine for as long as it runs.)
        let source = Arc::downgrade(source);
        tokio::spawn(async move {
            let mut turns = Turns::default();
            loop {
                let next = turns.next(Instant::now());
                tokio::select! {
                    event = events.recv() => match event {
                        Ok(event) => {
                            let known = turns.0.contains_key(&event.session);
                            turns.hear(&event.session, event.kind, &event.data, Instant::now());
                            if !known && turns.0.contains_key(&event.session) {
                                if let Some(source) = source.upgrade()
                                    && let Ok(Some(header)) = source.session(&event.session).await
                                    && let Some(turn) = turns.0.get_mut(&event.session)
                                {
                                    turn.bot = kuvo_store::bot_note::is_bot(&Value::Object(header.clone()));
                                    turn.evidence.agent = header.get("model")
                                        .and_then(|model| model["providerID"].as_str())
                                        .and_then(super::turn_words::agent_title);
                                }
                                if let Some(asks) = &mut asks {
                                    turns.asks(&asks.borrow_and_update(), Instant::now());
                                }
                            }
                            if !known || matches!(event.kind, "session.execution.started" | "session.inbox.delivered") {
                                whose(&mut turns, &event.session, &source).await;
                            }
                            // (Its turn goes on after its agent finished speaking: for what it left running.)
                            held(&mut turns, &event.session, &source).await;
                        }
                        Err(NotHeard::Missed) => lines.missed(&mut turns),
                        Err(NotHeard::Closed) => return,
                    },
                    changed = async {
                        match &mut asks {
                            Some(asks) => asks.changed().await,
                            None => std::future::pending().await,
                        }
                    } => match (changed, &mut asks) {
                        (Ok(()), Some(waiting)) => turns.asks(&waiting.borrow_and_update(), Instant::now()),
                        _ => asks = None,
                    },
                    changed = async {
                        match &mut left {
                            Some(left) => left.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_err() { left = None; }
                        let finished: Vec<String> = turns.0.iter().filter(|(_, turn)| turn.evidence.finished).map(|(id, _)| id.clone()).collect();
                        for id in finished {
                            held(&mut turns, &id, &source).await;
                        }
                    },
                    () = async {
                        match next {
                            Some(at) => timer_fires::sleep_until(Timer::EngineActivity, at).await,
                            None => std::future::pending().await,
                        }
                    } => {},
                }
                let streamed = |id: &str| events.streamed_at(id).map(|at| Duration::from_millis(crate::disk::now().saturating_sub(at)));
                lines.tell(&mut turns, streamed, Instant::now());
            }
        });
    }
}

/// Whether a bot's turn is one it's at by itself, as what its chat shows says ([`super::bot_turns`]).
async fn whose(turns: &mut Turns, session: &str, source: &std::sync::Weak<dyn AgentSessionSource>) {
    let Some(turn) = turns.0.get_mut(session).filter(|turn| turn.bot) else { return };
    if let Some(source) = source.upgrade()
        && let Ok(live) = super::bot_turns::live_turn(&*source, session).await
    {
        turn.unasked = !live.theirs;
        turn.why = live.why;
    }
}

/// What a turn whose agent finished speaking still runs for.
async fn held(turns: &mut Turns, session: &str, source: &std::sync::Weak<dyn AgentSessionSource>) {
    let Some(turn) = turns.0.get_mut(session) else { return };
    let left = match source.upgrade() {
        Some(source) if turn.evidence.finished => source.left_running(session).await.ok().flatten(),
        _ => None,
    };
    let some = |key: &str| left.as_ref().is_some_and(|left| left[key].as_array().is_some_and(|rows| !rows.is_empty()));
    let what = if some("subagents") {
        Some(Work("Waiting", "for a subagent"))
    } else {
        some("commands").then_some(Work("Waiting", "for a command"))
    };
    turn.evidence.held(what, Instant::now());
}

impl crate::Engine {
    /// Read the prompt id and its activity together. No transcript lookup can race this turn.
    pub fn group_activity(&self, session: &str, prompt: &str) -> GroupActivity {
        self.activities.group(session, prompt)
    }

    /// As `group_activity`, and where its events don't say (they were missed, or came before this
    /// started) from what the conversation itself says: whether that turn runs, and asks.
    pub async fn group_doing(&self, session: &str, prompt: &str) -> GroupActivity {
        let said = self.group_activity(session, prompt);
        let Some(source) = self.agent_source().filter(|_| said == GroupActivity::Unknown) else { return said };
        if !source.running_changes().is_some_and(|running| running.borrow().contains(session)) {
            return said;
        }
        let Ok(rows) = source.recent(session, 64).await else { return said };
        // (Newest first: what came since the turn before.)
        let Some(asked) = rows.iter().position(|row| row["id"] == prompt) else { return said };
        if rows[..asked].iter().any(|row| row["type"] == "idle") {
            return GroupActivity::Busy;
        }
        let asks = source.waiting().and_then(|asks| stands_still(&asks.borrow(), session));
        GroupActivity::stands(asks)
    }

    /// What `session`'s running turn is doing, as its line says it now (`activity`).
    pub fn activity(&self, session: &str) -> Option<Value> {
        let now = self.activities.now.lock().unwrap_or_else(PoisonError::into_inner);
        now.get(session).map(|said| {
            let mut json = said.json(Instant::now());
            // (Its turn's start says it, so the line's changes don't say it again.)
            if let Some(why) = &said.why {
                json["why"] = json!(why);
            }
            json
        })
    }

    /// Why a bot is at `session`'s running turn, which nobody asked it for in its chat
    /// (`turn_why`); none for any other turn, or while nothing runs.
    pub fn why_at_work(&self, session: &str) -> Option<Arc<str>> {
        self.activities.now.lock().unwrap_or_else(PoisonError::into_inner).get(session)?.why.clone()
    }

    /// Each time `why_at_work` changes for a turn that goes on.
    pub fn why_changes(&self) -> watch::Receiver<u64> {
        self.activities.whys.subscribe()
    }

    /// The lines' changes from now on, each as the event its conversation's feed says ([`EVENT`]).
    pub fn activity_changes(&self) -> ActivityChanges {
        ActivityChanges(self.activities.changes.subscribe())
    }
}

/// The changes of the running turns' lines, for one listener.
pub struct ActivityChanges(broadcast::Receiver<(String, Value)>);

impl ActivityChanges {
    /// The next change: its conversation, and its event's data. (One that fell behind goes on from
    /// what's still kept: only the newest matters.)
    pub async fn recv(&mut self) -> Option<(String, Value)> {
        loop {
            match self.0.recv().await {
                Ok((session, activity)) => {
                    let data = json!({ "sessionID": session, "activity": activity });
                    return Some((session, data));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}
