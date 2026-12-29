//! What a running turn's events prove it does: each step the agent began, with its words, until it
//! ended; and what else holds the turn. Nothing here says when the line changes: that's
//! [`super::pace`].

use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::{MINUTE, QUIET};
use crate::conversation::{live_words::{self, Kind, Words, Work}, tool_words};

/// How many steps are kept: an agent whose ends never come can't grow this without end.
const MOST: usize = 256;

/// How many steps in a row didn't work, up to now. One is ordinary work, [`FAILING`] aren't.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Failed(u32);

const FAILING: u32 = 3;

impl Failed {
    /// Whether an event ended a step, and well.
    pub(crate) fn hear(&mut self, kind: &str, data: &Value) -> Option<bool> {
        let well = match kind {
            "session.tool.success" => ended_well(data),
            "session.tool.failed" => false,
            _ => return None,
        };
        self.0 = if well { 0 } else { self.0.saturating_add(1) };
        Some(well)
    }

    /// Several in a row didn't work, and none has since.
    pub(crate) fn again_and_again(self) -> bool {
        self.0 >= FAILING
    }
}

/// How often a silent turn is listened to again.
const LISTEN: Duration = Duration::from_secs(5);

/// What the turn stands still for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Asks {
    Answer,
    /// An approval.
    Ok,
}

/// What the line can be about: a tool call by its id, or what else a turn does.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Of {
    Tool(String),
    /// The agent writes to you.
    Text,
    Summary,
    Retry,
    /// Its agent finished speaking, and the turn goes on for what it left running.
    Held,
}

impl Of {
    pub(super) fn key(&self) -> &str {
        match self {
            Self::Tool(id) => id,
            Self::Text => "text",
            Self::Summary => "summary",
            Self::Retry => "retry",
            Self::Held => "held",
        }
    }

    /// Whether its words are false as soon as it's over.
    pub(super) fn passes(&self) -> bool {
        matches!(self, Self::Summary | Self::Retry | Self::Held)
    }
}

#[derive(Clone, Debug)]
pub(super) struct Step {
    pub(super) of: Of,
    /// Its tool, for when its input is told again without it.
    name: String,
    pub(super) words: Words,
    pub(super) began: Instant,
    /// Whether it ended well.
    pub(super) ended: Option<bool>,
    /// Whether it's one of the turn's steps, as its count says them.
    pub(super) counts: bool,
    waits_for_you: bool,
    /// Some agents tell their plan by one call, open for as long as their turn.
    pub(super) plan: bool,
    /// Which of the agent's answers called it.
    answer: u32,
    /// The agent went on without it: its end was never told, or it runs beside what came after.
    pub(super) aside: bool,
}

impl Step {
    /// Whether the agent is at it, so the line may stay on it, and silence means nothing.
    pub(super) fn holds(&self) -> bool {
        self.ended.is_none() && !self.aside && !self.plan
    }
}

#[derive(Debug)]
pub(super) struct Evidence {
    pub(super) steps: Vec<Step>,
    /// The calls whose input is still being written: their ids and tools.
    asked: Vec<(String, String)>,
    /// How many answers the agent has finished: calls of the same one run side by side.
    answer: u32,
    /// Whether the agent said or did anything yet.
    pub(super) heard: bool,
    /// When the turn began.
    pub(super) since: Instant,
    pub(super) asks: Option<Asks>,
    /// Its agent finished speaking, and the turn goes on.
    pub(super) finished: bool,
    failed: Failed,
    last_word: Instant,
    /// Heard from the turn's start, so its steps can be counted.
    pub(super) whole: bool,
    pub(super) agent: Option<&'static str>,
}

impl Evidence {
    pub(super) fn new(whole: bool, now: Instant) -> Self {
        Self {
            steps: Vec::new(),
            asked: Vec::new(),
            answer: 0,
            heard: false,
            since: now,
            asks: None,
            finished: false,
            failed: Failed::default(),
            last_word: now,
            whole,
            agent: None,
        }
    }

    /// The turn goes on in one that takes its place.
    pub(super) fn restart(&mut self, now: Instant) {
        let mut steps = std::mem::take(&mut self.steps);
        steps.retain(|step| step.ended.is_some());
        *self = Self { steps, agent: self.agent, asks: self.asks, ..Self::new(self.whole, now) };
    }

    /// Whether an event only comes from a turn under way.
    pub(super) fn of_a_turn(kind: &str) -> bool {
        matches!(
            kind,
            "session.step.started" | "session.text.started" | "session.reasoning.started" | "session.tool.input.started" | "session.tool.called"
        )
    }

    pub(super) fn hear(&mut self, kind: &str, data: &Value, now: Instant) {
        let id = || data["id"].as_str().or_else(|| data["callID"].as_str()).unwrap_or_default().to_owned();
        match kind {
            "session.step.started" => {
                self.goes_on();
                self.leave(|_| true);
            }
            "session.step.ended" => {
                // (Its tools may run on after it; what it was saying is over.)
                self.asked.clear();
                self.end(&Of::Text, true);
                self.answer += 1;
                self.finished = data["finish"] != "tool-calls";
            }
            "session.text.started" => {
                self.goes_on();
                self.leave(|_| true);
                self.begin(Of::Text, Work("Writing", "").words(), now);
            }
            "session.text.ended" => self.end(&Of::Text, true),
            "session.reasoning.started" => {
                self.goes_on();
                self.leave(|_| true);
            }
            "session.tool.input.started" => {
                self.goes_on();
                let (id, name) = (id(), data["name"].as_str().unwrap_or_default().to_owned());
                // (Told again as another tool, once its input names the one it runs.)
                self.asked.retain(|(asked, _)| *asked != id);
                if self.asked.len() >= MOST {
                    self.asked.remove(0);
                }
                self.asked.push((id, name));
            }
            "session.tool.called" => {
                self.goes_on();
                self.called(id(), data, now);
            }
            "session.tool.success" | "session.tool.failed" => {
                let (id, well) = (id(), self.failed.hear(kind, data) == Some(true));
                let of = Of::Tool(id.clone());
                if !self.steps.iter().any(|step| step.of == of && step.ended.is_none()) {
                    // (One whose call wasn't heard.)
                    self.called(id, data, now);
                }
                self.end(&of, well);
            }
            "session.compaction.started" => {
                self.begin(Of::Summary, Work("Summarising", "").words(), now);
            }
            "session.compaction.ended" | "session.compaction.failed" => self.end(&Of::Summary, true),
            "session.retry.scheduled" => {
                self.asked.clear();
                self.end(&Of::Text, true);
                if !self.steps.iter().any(|step| step.of == Of::Retry && step.ended.is_none()) {
                    self.begin(Of::Retry, Words { kind: Kind::Again, ..Work("Trying again", "").words() }, now);
                }
            }
            "session.tool.progress" => {
                // (It does run, beside what the agent did since.)
                let (of, answer) = (Of::Tool(id()), self.answer);
                for step in self.steps.iter_mut().filter(|step| step.of == of && step.aside) {
                    (step.aside, step.answer) = (false, answer);
                }
            }
            "session.reasoning.ended" | "session.tool.input.ended" => {}
            _ => return,
        }
        self.heard = true;
        self.last_word = now;
    }

    fn called(&mut self, id: String, data: &Value, now: Instant) {
        let asked = self.asked.iter().position(|(asked, _)| *asked == id).map(|at| self.asked.remove(at).1);
        let of = Of::Tool(id.clone());
        let open = self.steps.iter().position(|step| step.of == of && step.ended.is_none());
        let name = data["name"].as_str().map(str::to_owned).or(asked).or_else(|| open.map(|at| self.steps[at].name.clone())).unwrap_or_default();
        let input = &data["input"];
        let words = live_words::words(&name, input);
        // (Told again as more of its input is known: it's the same step.)
        if open.is_none() {
            let answer = self.answer;
            self.leave(|step| step.answer < answer);
            self.end(&Of::Text, true);
            self.begin(of.clone(), words.clone(), now);
        }
        let Some(step) = self.steps.iter_mut().find(|step| step.of == of && step.ended.is_none()) else { return };
        step.words = words;
        step.counts = tool_words::counts(&name, input);
        step.waits_for_you = live_words::waits_for_you(&name, input);
        step.plan = live_words::is_plan(&name, input);
        step.name = name;
    }

    /// The agent went on: a tool still open that's one of `which` is no longer what it does.
    fn leave(&mut self, which: impl Fn(&Step) -> bool) {
        for step in self.steps.iter_mut().filter(|step| step.ended.is_none() && matches!(step.of, Of::Tool(_)) && which(step)) {
            step.aside = true;
        }
    }

    fn goes_on(&mut self) {
        self.end(&Of::Retry, true);
        self.end(&Of::Held, true);
        self.finished = false;
    }

    fn begin(&mut self, of: Of, words: Words, now: Instant) {
        self.steps.retain(|step| step.of != of);
        if self.steps.len() >= MOST {
            self.steps.remove(0);
        }
        let answer = self.answer;
        self.steps.push(Step { of, name: String::new(), words, began: now, ended: None, counts: false, waits_for_you: false, plan: false, answer, aside: false });
    }

    fn end(&mut self, of: &Of, well: bool) {
        for step in self.steps.iter_mut().filter(|step| step.of == *of && step.ended.is_none()) {
            step.ended = Some(well);
        }
    }

    /// Whether several steps in a row didn't work, and none has since.
    pub(super) fn failing(&self) -> bool {
        self.failed.again_and_again()
    }

    /// What the turn stands still for you for.
    pub(super) fn asks_you(&self) -> Option<Asks> {
        self.asks.or_else(|| self.steps.iter().any(|step| step.waits_for_you && step.holds()).then_some(Asks::Answer))
    }

    pub(super) fn asks(&mut self, asks: Option<Asks>, now: Instant) {
        if self.asks.is_some() && asks.is_none() {
            // (You answered: the agent's silence, and what waited for you, count from here.)
            self.last_word = now;
            for step in self.steps.iter_mut().filter(|step| step.ended.is_none()) {
                step.began = now;
            }
        }
        self.asks = asks;
    }

    /// What the turn waits for, its agent finished speaking.
    pub(super) fn held(&mut self, what: Option<Work>, now: Instant) {
        let was = self.steps.iter().find(|step| step.of == Of::Held && step.ended.is_none()).map(|step| step.words.work);
        if was == what {
            return;
        }
        self.end(&Of::Held, true);
        if let Some(what) = what {
            self.begin(Of::Held, what.words(), now);
        }
        self.last_word = now;
    }

    /// Words or thinking came `ago`, which are no events.
    pub(super) fn streamed(&mut self, ago: Duration, now: Instant) {
        if let Some(at) = now.checked_sub(ago) {
            self.last_word = self.last_word.max(at);
        }
    }

    /// Whether the agent itself is to say something next: silence means something only then. A
    /// command may print nothing for an hour, and you may take as long as you like.
    fn agents_word(&self) -> bool {
        self.asks.is_none() && self.steps.iter().all(|step| !step.holds() || step.of == Of::Text)
    }

    /// How many minutes the agent has said nothing, where that's long enough to say.
    pub(super) fn quiet(&self, now: Instant) -> Option<u64> {
        let silent = now.saturating_duration_since(self.last_word);
        (self.agents_word() && silent >= QUIET).then(|| silent.as_secs() / MINUTE.as_secs())
    }

    /// When its silence is looked at next.
    pub(super) fn due(&self, now: Instant) -> Option<Instant> {
        match self.quiet(now) {
            // (Words that stream again are no event; and each minute more is said as it's reached.)
            Some(minutes) => Some((self.last_word + MINUTE * (minutes + 1) as u32).min(now + LISTEN)),
            None => self.agents_word().then(|| self.last_word + QUIET),
        }
    }
}

/// Whether a call that didn't fail ended well, as far as its end says: a command's exit code, and
/// not that it goes on in the background.
fn ended_well(state: &Value) -> bool {
    let metadata = &state["metadata"];
    metadata["status"] != "running" && ["exit", "exitCode"].iter().all(|key| metadata[*key].as_i64().unwrap_or(0) == 0)
}
