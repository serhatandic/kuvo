//! What a running turn is doing right now, for the one line under its conversation: the phase
//! ("Reading", "Running a command"), since when, and how many steps the turn has taken. Only from
//! what its agent said it began and ended, never guessed from how long something takes.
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
use tokio::{sync::broadcast, time::Instant};

use crate::{AgentAsk, AgentSessionSource, NotHeard};
use evidence::Evidence;
use pace::Pace;

/// The event a change of the line is told as: `sessionID`, and `activity` as [`Said`] is written
/// (`null`: what it's doing isn't known, as when events were missed).
pub const EVENT: &str = "session.activity.updated";
/// How often at most the line is told again for what isn't a new phase: its step count.
const COUNT: Duration = Duration::from_secs(1);
/// How long without a word before the line says so.
const QUIET: Duration = Duration::from_secs(120);
const MINUTE: Duration = Duration::from_secs(60);

/// What a turn is doing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Phase {
    /// Kuvo starts the agent for this turn.
    Starting,
    /// Asked, or a step ended: nothing newer from the agent yet.
    Waiting,
    Reasoning,
    Writing,
    /// The agent fills in a tool call, which hasn't run yet.
    Preparing,
    Reading,
    Searching,
    Editing,
    Running,
    Using,
    Asking,
    Subagent,
    Command,
    Sending,
    Passing,
    Retrying,
    Summarizing,
    You,
    /// No word from the agent for this many minutes.
    Quiet(u64),
}

impl Phase {
    fn word(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Waiting => "waiting",
            Self::Reasoning => "reasoning",
            Self::Writing => "writing",
            Self::Preparing => "preparing",
            Self::Reading => "reading",
            Self::Searching => "searching",
            Self::Editing => "editing",
            Self::Running => "running",
            Self::Using => "using",
            Self::Asking => "asking",
            Self::Subagent => "subagent",
            Self::Command => "command",
            Self::Sending => "sending",
            Self::Passing => "passing",
            Self::Retrying => "retrying",
            Self::Summarizing => "summarizing",
            Self::You => "you",
            Self::Quiet(_) => "quiet",
        }
    }

    /// Which mark stands for it. A client draws these six and needs to know no phase.
    fn mark(self) -> &'static str {
        match self {
            Self::Starting | Self::Waiting | Self::Reasoning | Self::Retrying | Self::Summarizing => "think",
            Self::Reading | Self::Searching => "look",
            Self::Writing | Self::Preparing | Self::Editing | Self::Running | Self::Using => "make",
            Self::Asking | Self::Subagent | Self::Command | Self::Sending | Self::Passing => "other",
            Self::You => "you",
            Self::Quiet(_) => "none",
        }
    }

    fn title(self, agent: Option<&str>) -> String {
        let agent = agent.unwrap_or("the agent");
        match self {
            Self::Waiting => return format!("Waiting for {agent}"),
            Self::Quiet(minutes) => return format!("No word from {agent} for {minutes} min"),
            Self::Starting => "Starting",
            Self::Reasoning => "Reasoning",
            Self::Writing => "Writing",
            Self::Preparing => "Preparing a tool",
            Self::Reading => "Reading",
            Self::Searching => "Searching",
            Self::Editing => "Editing",
            Self::Running => "Running a command",
            Self::Using => "Using a tool",
            Self::Asking => "Asking a subagent",
            Self::Subagent => "Waiting for a subagent",
            Self::Command => "Waiting for a command",
            Self::Sending => "Sending a message",
            Self::Passing => "Passing the turn",
            Self::Retrying => "Retrying",
            Self::Summarizing => "Summarizing",
            Self::You => "Waiting on you",
        }
        .into()
    }
}

/// The line as it was last said.
#[derive(Clone, Debug, PartialEq)]
struct Said {
    phase: Phase,
    agent: Option<&'static str>,
    began: Instant,
    /// The steps the turn has finished; none where its start wasn't heard.
    steps: Option<u32>,
    /// Goes up with every line said here.
    order: u64,
}

impl Said {
    /// (`elapsed`, not a time of day: two computers' clocks differ. `order` only tells which of
    /// two is the newer, as when a conversation is read while its events come.)
    fn json(&self, now: Instant) -> Value {
        let mut said = json!({
            "phase": self.phase.word(),
            "mark": self.phase.mark(),
            "title": self.phase.title(self.agent),
            "order": self.order,
        });
        // (Its words say how long already.)
        if !matches!(self.phase, Phase::Quiet(_)) {
            said["elapsed"] = json!(now.saturating_duration_since(self.began).as_millis() as u64);
        }
        if let Some(steps) = self.steps {
            said["steps"] = json!(steps);
        }
        said
    }
}

/// One running turn.
struct Turn {
    evidence: Evidence,
    pace: Pace,
    said: Option<Said>,
    told: Instant,
}

impl Turn {
    /// `whole`: heard from its start, so its steps can be counted.
    fn new(whole: bool, now: Instant) -> Self {
        let evidence = Evidence::new(whole, now);
        let (phase, began) = evidence.phase(now);
        Self { pace: Pace::new(phase, began, now), evidence, said: None, told: now }
    }

    /// What's to be told now, if anything is.
    fn step(&mut self, now: Instant) -> Option<Value> {
        let (phase, began) = self.evidence.phase(now);
        self.pace.tell(phase, began, now);
        self.pace.step(now);
        let (phase, began) = self.pace.shown();
        let mut next = Said { phase, agent: self.evidence.agent, began, steps: self.evidence.steps, order: 0 };
        if let Some(said) = &self.said {
            next.order = said.order;
            if *said == next {
                return None;
            }
        }
        let same = self.said.as_ref().is_some_and(|said| said.phase == phase && said.agent == next.agent);
        if same && now < self.told + COUNT {
            return None;
        }
        // (By the clock, so it goes on going up after Kuvo starts again.)
        next.order = crate::disk::now().max(next.order + 1);
        let said = next.json(now);
        self.said = Some(next);
        self.told = now;
        Some(said)
    }

    /// When something may be to tell with nothing new heard.
    fn next(&self, now: Instant) -> Option<Instant> {
        let (phase, began) = self.pace.shown();
        let count = self.said.as_ref()
            .filter(|said| said.steps != self.evidence.steps || said.phase == phase && said.began != began)
            .map(|_| self.told + COUNT);
        [self.pace.due(), self.evidence.due(now), count].into_iter().flatten().min()
    }
}

/// The running turns, as their events, their asks and what they left running say.
#[derive(Default)]
struct Turns(HashMap<String, Turn>);

impl Turns {
    fn hear(&mut self, session: &str, kind: &str, data: &Value, now: Instant) {
        match kind {
            "session.execution.started" => {
                // (One that goes on in this turn keeps its count.)
                if let Some(turn) = self.0.get_mut(session) {
                    turn.evidence.restart(now);
                } else {
                    self.0.insert(session.to_owned(), Turn::new(true, now));
                }
            }
            "session.execution.interrupted" if data["reason"] == "superseded" => {}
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
            let asks = asks.iter().any(|ask| ask.session == *id && ask.ask != AgentAsk::PostedQuestion);
            turn.evidence.asks(asks, now);
        }
    }

    fn next(&self, now: Instant) -> Option<Instant> {
        self.0.values().filter_map(|turn| turn.next(now)).min()
    }
}

/// The line of every running turn here, and its changes as they're told.
#[derive(Clone)]
pub(crate) struct Activities {
    now: Arc<Mutex<HashMap<String, Said>>>,
    changes: broadcast::Sender<(String, Value)>,
}

impl Default for Activities {
    fn default() -> Self {
        Self { now: Default::default(), changes: broadcast::channel(256).0 }
    }
}

impl Activities {
    fn tell(&self, turns: &mut Turns, streamed: impl Fn(&str) -> Option<Duration>, now: Instant) {
        let mut kept = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|id, _| turns.0.contains_key(id));
        for (id, turn) in &mut turns.0 {
            // (Only asked for as its silence is to be said.)
            if turn.evidence.quiet(now).is_some() && let Some(ago) = streamed(id) {
                turn.evidence.streamed(ago, now);
            }
            if let Some(said) = turn.step(now) {
                if let Some(line) = &turn.said {
                    kept.insert(id.clone(), line.clone());
                }
                let _ = self.changes.send((id.clone(), said));
            }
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
                                    turn.evidence.agent = header.get("model")
                                        .and_then(|model| model["providerID"].as_str())
                                        .and_then(super::turn_words::agent_title);
                                }
                                if let Some(asks) = &mut asks {
                                    turns.asks(&asks.borrow_and_update(), Instant::now());
                                }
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

/// What a turn whose agent finished speaking still runs for.
async fn held(turns: &mut Turns, session: &str, source: &std::sync::Weak<dyn AgentSessionSource>) {
    let Some(turn) = turns.0.get_mut(session) else { return };
    let left = match source.upgrade() {
        Some(source) if turn.evidence.finished => source.left_running(session).await.ok().flatten(),
        _ => None,
    };
    let some = |key: &str| left.as_ref().is_some_and(|left| left[key].as_array().is_some_and(|rows| !rows.is_empty()));
    let phase = if some("subagents") {
        Some(Phase::Subagent)
    } else if some("commands") {
        Some(Phase::Command)
    } else {
        None
    };
    turn.evidence.held(phase, Instant::now());
}

impl crate::Engine {
    /// What `session`'s running turn is doing, as its line says it now (`activity`).
    pub fn activity(&self, session: &str) -> Option<Value> {
        let now = self.activities.now.lock().unwrap_or_else(PoisonError::into_inner);
        now.get(session).map(|said| said.json(Instant::now()))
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
