//! What a running turn's events prove it's doing. Each thing the agent began and hasn't ended is
//! kept in the order it began: the newest is what it does now, and as that ends, what it was doing
//! before it goes on.

use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::{MINUTE, Phase, QUIET};
use crate::conversation::tool_words;

/// How many open things are kept: an agent whose ends never come can't grow this without end.
const MOST: usize = 64;

/// How often a silent turn is listened to again.
const LISTEN: Duration = Duration::from_secs(5);

/// Something the agent began: a tool call by its id, or the words or thinking under way.
#[derive(Debug, PartialEq)]
enum Of {
    Tool(String),
    Text,
    Reasoning,
}

#[derive(Debug)]
struct Open {
    of: Of,
    phase: Phase,
    began: Instant,
    /// The tool's name; as its input still streams it isn't running yet.
    tool: Option<String>,
    called: bool,
}

#[derive(Debug)]
pub(super) struct Evidence {
    open: Vec<Open>,
    /// Nothing under way: starting, or waiting for the agent, since then.
    base: (Phase, Instant),
    asks: Option<Instant>,
    summarizing: Option<Instant>,
    retrying: Option<Instant>,
    held: Option<(Phase, Instant)>,
    /// Its agent finished speaking, and the turn goes on.
    pub(super) finished: bool,
    last_word: Instant,
    pub(super) steps: Option<u32>,
    pub(super) agent: Option<&'static str>,
}

impl Evidence {
    /// `whole`: heard from the turn's start.
    pub(super) fn new(whole: bool, now: Instant) -> Self {
        Self {
            open: Vec::new(),
            base: (if whole { Phase::Starting } else { Phase::Waiting }, now),
            asks: None,
            summarizing: None,
            retrying: None,
            held: None,
            finished: false,
            last_word: now,
            steps: whole.then_some(0),
            agent: None,
        }
    }

    /// The turn goes on in one that takes its place.
    pub(super) fn restart(&mut self, now: Instant) {
        *self = Self { steps: self.steps, agent: self.agent, asks: self.asks, ..Self::new(true, now) };
    }

    /// Whether an event only comes from a turn under way.
    pub(super) fn of_a_turn(kind: &str) -> bool {
        matches!(
            kind,
            "session.step.started" | "session.text.started" | "session.reasoning.started" | "session.tool.input.started" | "session.tool.called"
        )
    }

    pub(super) fn hear(&mut self, kind: &str, data: &Value, now: Instant) {
        let id = || Of::Tool(data["id"].as_str().or_else(|| data["callID"].as_str()).unwrap_or_default().to_owned());
        match kind {
            "session.step.started" => {
                self.goes_on();
                self.base = (Phase::Waiting, now);
            }
            "session.step.ended" => {
                // (Its tools may run on after it; what it was saying is over.)
                self.open.retain(|open| open.called);
                self.base = (Phase::Waiting, now);
                self.finished = data["finish"] != "tool-calls";
            }
            "session.text.started" => {
                self.goes_on();
                self.begin(Of::Text, Phase::Writing, None, false, now);
            }
            "session.reasoning.started" => {
                self.goes_on();
                self.begin(Of::Reasoning, Phase::Reasoning, None, false, now);
            }
            "session.text.ended" => self.end(&Of::Text, now),
            "session.reasoning.ended" => self.end(&Of::Reasoning, now),
            "session.tool.input.started" => {
                self.goes_on();
                let name = data["name"].as_str().unwrap_or_default();
                // (Writing what a subagent is asked is asking it.)
                let phase = match tool_words::phase(name, &Value::Null) {
                    Phase::Subagent => Phase::Asking,
                    _ => Phase::Preparing,
                };
                self.begin(id(), phase, Some(name.to_owned()), false, now);
            }
            "session.tool.called" => {
                self.goes_on();
                let of = id();
                let began = self.open.iter().find(|open| open.of == of).and_then(|open| open.tool.clone());
                let name = data["name"].as_str().map(str::to_owned).or(began).unwrap_or_default();
                let phase = tool_words::phase(&name, &data["input"]);
                self.begin(of, phase, Some(name), true, now);
            }
            "session.tool.success" | "session.tool.failed" => {
                let of = id();
                let began = self.open.iter().find(|open| open.of == of).and_then(|open| open.tool.clone());
                let name = data["name"].as_str().map(str::to_owned).or(began).unwrap_or_default();
                if tool_words::counts(&name, &data["input"]) && let Some(steps) = &mut self.steps {
                    *steps += 1;
                }
                self.end(&of, now);
            }
            "session.compaction.started" => self.summarizing = Some(now),
            "session.compaction.ended" | "session.compaction.failed" => {
                self.summarizing = None;
                self.base.1 = now;
            }
            "session.retry.scheduled" => {
                self.open.retain(|open| open.called);
                self.retrying.get_or_insert(now);
            }
            "session.tool.input.ended" | "session.tool.progress" => {}
            _ => return,
        }
        self.last_word = now;
    }

    fn goes_on(&mut self) {
        (self.retrying, self.finished, self.held) = (None, false, None);
    }

    fn begin(&mut self, of: Of, phase: Phase, tool: Option<String>, called: bool, now: Instant) {
        self.open.retain(|open| open.of != of);
        if self.open.len() >= MOST {
            self.open.remove(0);
        }
        self.open.push(Open { of, phase, began: now, tool, called });
    }

    fn end(&mut self, of: &Of, now: Instant) {
        self.open.retain(|open| open.of != *of);
        self.base = (Phase::Waiting, now);
    }

    pub(super) fn asks(&mut self, asks: bool, now: Instant) {
        if self.asks.is_some() && !asks {
            // (You answered: the agent's silence counts from here.)
            self.last_word = now;
        }
        self.asks = asks.then(|| self.asks.unwrap_or(now));
    }

    /// What the turn is held for, its agent finished speaking.
    pub(super) fn held(&mut self, phase: Option<Phase>, now: Instant) {
        if self.held.map(|(phase, _)| phase) == phase {
            return;
        }
        self.held = phase.map(|phase| (phase, now));
        self.last_word = now;
    }

    /// Words or thinking came `ago`, which are no events.
    pub(super) fn streamed(&mut self, ago: Duration, now: Instant) {
        if let Some(at) = now.checked_sub(ago) {
            self.last_word = self.last_word.max(at);
        }
    }

    /// What it does with nothing said of its silence.
    fn doing(&self) -> (Phase, Instant) {
        if let Some(at) = self.asks {
            return (Phase::You, at);
        }
        if let Some(at) = self.summarizing {
            return (Phase::Summarizing, at);
        }
        if let Some(at) = self.retrying {
            return (Phase::Retrying, at);
        }
        if let Some(open) = self.open.last() {
            return (open.phase, open.began);
        }
        self.held.unwrap_or(self.base)
    }

    /// Whether the agent itself is to say something next: silence means something only then. A
    /// command may print nothing for an hour, and you may take as long as you like.
    fn agents_word(&self) -> bool {
        self.asks.is_none() && self.summarizing.is_none() && self.retrying.is_none() && self.held.is_none()
            && !self.open.iter().any(|open| open.called)
    }

    /// How long the agent has said nothing, where that's long enough to say.
    pub(super) fn quiet(&self, now: Instant) -> Option<Duration> {
        let silent = now.saturating_duration_since(self.last_word);
        (self.agents_word() && silent >= QUIET).then_some(silent)
    }

    /// What it's doing, and since when.
    pub(super) fn phase(&self, now: Instant) -> (Phase, Instant) {
        match self.quiet(now) {
            Some(silent) => (Phase::Quiet(silent.as_secs() / MINUTE.as_secs()), self.last_word),
            None => self.doing(),
        }
    }

    /// When its silence is looked at next.
    pub(super) fn due(&self, now: Instant) -> Option<Instant> {
        match self.quiet(now) {
            // (Words that stream again are no event; and each minute more is said as it's reached.)
            Some(silent) => {
                let minute = self.last_word + MINUTE * (silent.as_secs() / MINUTE.as_secs() + 1) as u32;
                Some(minute.min(now + LISTEN))
            }
            None => self.agents_word().then(|| self.last_word + QUIET),
        }
    }
}
