//! What a running turn's events prove it did and does: each step the agent began, with its words, and
//! how it ended; and what else holds the turn. Nothing here says when the line changes: that's
//! [`super::pace`].

use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::{MINUTE, QUIET};
use crate::conversation::{live_words::{self, End, Words}, tool_words};

/// How many steps are kept: an agent whose ends never come can't grow this without end.
const MOST: usize = 256;

/// How often a silent turn is listened to again.
const LISTEN: Duration = Duration::from_secs(5);

/// A subagent's call that ends within this only started it.
const ONLY_STARTED: Duration = Duration::from_secs(5);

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

    /// Whether nothing is left to say of it once it's over.
    pub(super) fn passes(&self) -> bool {
        matches!(self, Self::Text | Self::Retry | Self::Held)
    }
}

#[derive(Clone, Debug)]
pub(super) struct Step {
    pub(super) of: Of,
    /// Its tool, for when its input is told again without it.
    name: String,
    pub(super) words: Words,
    pub(super) began: Instant,
    pub(super) ended: Option<End>,
    /// Whether the line has said it, or let it pass for a newer one.
    pub(super) seen: bool,
    /// Whether it's one of the turn's steps, as its count says them.
    pub(super) counts: bool,
    waits_for_you: bool,
    /// Some agents tell their plan by one call, open for as long as their turn.
    plan: bool,
    /// Which of the agent's answers called it.
    answer: u32,
    /// The agent went on without it: its end was never told, or it runs beside what came after.
    /// Its end is still said, if it comes.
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
    /// When the agent first said or did anything.
    pub(super) woke: Option<Instant>,
    /// Whether the agent's words came since its last step.
    pub(super) flows: bool,
    /// When its thinking began, while that's the last thing it said.
    pub(super) thinks: Option<Instant>,
    /// When the last step ended, or the turn began.
    pub(super) since: Instant,
    pub(super) asks: bool,
    /// Its agent finished speaking, and the turn goes on.
    pub(super) finished: bool,
    last_word: Instant,
    /// Heard from the turn's start, so its steps can be counted.
    pub(super) whole: bool,
    pub(super) agent: Option<&'static str>,
}

fn passing(doing: &str, object: &str) -> Words {
    Words::new(doing, doing, object)
}

impl Evidence {
    pub(super) fn new(whole: bool, now: Instant) -> Self {
        Self {
            steps: Vec::new(),
            asked: Vec::new(),
            answer: 0,
            woke: None,
            flows: false,
            thinks: None,
            since: now,
            asks: false,
            finished: false,
            last_word: now,
            whole,
            agent: None,
        }
    }

    /// The turn goes on in one that takes its place.
    pub(super) fn restart(&mut self, now: Instant) {
        let mut steps = std::mem::take(&mut self.steps);
        steps.retain(|step| step.ended.is_some());
        *self = Self { steps, agent: self.agent, asks: self.asks, woke: self.woke, ..Self::new(self.whole, now) };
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
                (self.flows, self.thinks) = (false, None);
            }
            "session.step.ended" => {
                // (Its tools may run on after it; what it was saying is over.)
                self.asked.clear();
                self.end(&Of::Text, End::Did);
                self.answer += 1;
                self.finished = data["finish"] != "tool-calls";
            }
            "session.text.started" => {
                self.goes_on();
                self.leave(|_| true);
                (self.flows, self.thinks) = (true, None);
                self.begin(Of::Text, passing("Writing", ""), now);
            }
            "session.text.ended" => self.end(&Of::Text, End::Did),
            "session.reasoning.started" => {
                self.goes_on();
                self.leave(|_| true);
                (self.flows, self.thinks) = (true, Some(now));
            }
            "session.tool.input.started" => {
                self.goes_on();
                (self.flows, self.thinks) = (true, None);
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
                (self.flows, self.thinks) = (false, None);
                self.called(id(), data, now);
            }
            "session.tool.success" | "session.tool.failed" => {
                let (id, failed) = (id(), kind == "session.tool.failed");
                let of = Of::Tool(id.clone());
                if !self.steps.iter().any(|step| step.of == of && step.ended.is_none()) {
                    // (One whose call wasn't heard.)
                    self.called(id, data, now);
                }
                if let Some(step) = self.steps.iter_mut().find(|step| step.of == of && step.ended.is_none()) {
                    let mut end = step.words.ends(failed, data);
                    if step.words.subagent && end == End::Did && now.saturating_duration_since(step.began) < ONLY_STARTED {
                        step.words.starts();
                        end = End::Left;
                    }
                    self.end(&of, end);
                }
                self.since = now;
            }
            "session.compaction.started" => {
                self.begin(Of::Summary, Words::new("Summarizing", "Summarized", "the conversation so far"), now);
            }
            "session.compaction.ended" => {
                self.end(&Of::Summary, End::Did);
                self.since = now;
            }
            "session.compaction.failed" => self.steps.retain(|step| step.of != Of::Summary),
            "session.retry.scheduled" => {
                self.asked.clear();
                self.end(&Of::Text, End::Did);
                if !self.steps.iter().any(|step| step.of == Of::Retry && step.ended.is_none()) {
                    self.begin(Of::Retry, passing("Trying again", ""), now);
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
        if kind != "session.step.started" {
            self.woke.get_or_insert(now);
        }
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
            self.end(&Of::Text, End::Did);
            self.begin(of.clone(), words.clone(), now);
        }
        let Some(step) = self.steps.iter_mut().find(|step| step.of == of && step.ended.is_none()) else { return };
        step.words = words;
        step.counts = tool_words::counts(&name, input);
        step.waits_for_you = live_words::waits_for_you(&name, input);
        step.plan = live_words::is_plan(&name, input);
        // (Each time an open plan is told, it's news.)
        if step.plan && open.is_some() {
            (step.seen, step.aside, step.began) = (false, false, now);
        }
        step.name = name;
    }

    /// The agent went on: a tool still open that's one of `which` is no longer what it does.
    fn leave(&mut self, which: impl Fn(&Step) -> bool) {
        for step in self.steps.iter_mut().filter(|step| step.ended.is_none() && matches!(step.of, Of::Tool(_)) && which(step)) {
            step.aside = true;
        }
    }

    fn goes_on(&mut self) {
        self.end(&Of::Retry, End::Did);
        self.end(&Of::Held, End::Did);
        self.finished = false;
    }

    fn begin(&mut self, of: Of, words: Words, now: Instant) {
        self.steps.retain(|step| step.of != of);
        if self.steps.len() >= MOST {
            self.steps.remove(0);
        }
        let answer = self.answer;
        self.steps.push(Step { of, name: String::new(), words, began: now, ended: None, seen: false, counts: false, waits_for_you: false, plan: false, answer, aside: false });
    }

    fn end(&mut self, of: &Of, end: End) {
        for step in self.steps.iter_mut().filter(|step| step.of == *of && step.ended.is_none()) {
            step.ended = Some(end);
            // (That it failed is news, also where the line has gone on to another; and so is any end
            // of one the agent went on without.)
            step.seen &= end.note().is_none() && !step.aside;
        }
        // (What only passes and was never said leaves nothing.)
        self.steps.retain(|step| step.seen || step.ended.is_none() || !step.of.passes());
    }

    /// Whether the turn stands still for you.
    pub(super) fn waits_for_you(&self) -> bool {
        self.asks || self.steps.iter().any(|step| step.waits_for_you && step.holds())
    }

    pub(super) fn asks(&mut self, asks: bool, now: Instant) {
        if self.asks && !asks {
            // (You answered: the agent's silence, and what waited for you, count from here.)
            self.last_word = now;
            self.since = now;
            for step in self.steps.iter_mut().filter(|step| step.ended.is_none()) {
                step.began = now;
            }
        }
        self.asks = asks;
    }

    /// What the turn is held for ("a subagent"), its agent finished speaking.
    pub(super) fn held(&mut self, what: Option<&'static str>, now: Instant) {
        let was = self.steps.iter().find(|step| step.of == Of::Held && step.ended.is_none()).map(|step| step.words.object.clone());
        let object = what.map(|what| format!("for {what}"));
        if was == object {
            return;
        }
        self.end(&Of::Held, End::Did);
        if let Some(object) = object {
            self.begin(Of::Held, passing("Waiting", &object), now);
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
        !self.asks && self.steps.iter().all(|step| !step.holds() || step.of == Of::Text)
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
