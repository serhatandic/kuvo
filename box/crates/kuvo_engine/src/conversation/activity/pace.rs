//! When the line changes, and what it says then. A turn does something new many times a second, and
//! a line that followed it all would only flicker:
//!
//! - its words stay at least [`HOLD`], and the kind of work a face acts out at least [`KIND_HOLD`];
//! - a step is named once it has lasted [`NAMED`]; a quicker one never is. Several quick ones of a
//!   kind, one after the other for as long as that, are said by their kind ("Reading files");
//! - of several under way, the one that has run longest is named: a line on the newest would hide
//!   what the turn waits for. One the agent only waits for gives way to one it does itself;
//! - once it's over its words stay [`STAYS`], and then the agent is thinking. How a step ended is
//!   never said: one that failed is ordinary work;
//! - what needs you, and silence, are said at once. (So is a turn's end: its line goes with it.)

use std::time::Duration;

use tokio::time::Instant;

use super::evidence::{Asks, Evidence, Of, Step};
use crate::conversation::live_words::{Kind, Words, Work};

pub(super) const HOLD: Duration = Duration::from_secs(2);
pub(super) const KIND_HOLD: Duration = Duration::from_secs(3);
pub(super) const NAMED: Duration = Duration::from_secs(2);
pub(super) const STAYS: Duration = Duration::from_secs(3);
/// From when an app from before this line says how long something takes, and for what says itself
/// how long it takes ("Waiting 30 s").
pub(super) const LONG: Duration = Duration::from_secs(10);
const LONG_WAIT: Duration = Duration::from_secs(90);

/// Where a bot's eyes are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Look {
    /// Nothing is known of the turn yet.
    Start,
    Work,
    Think,
    You,
    Shut,
}

impl Look {
    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Work => "work",
            Self::Think => "think",
            Self::You => "you",
            Self::Shut => "shut",
        }
    }
}

/// How long what the line says has gone on.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Timed {
    pub(super) since: Instant,
    /// From when an app that puts it after the words does.
    pub(super) from: Duration,
}

/// The line, as it stands.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    /// Fixed words only. The private step id, verb and object never go to a group.
    pub(super) group: Work,
    /// Which step it's about.
    pub(super) step: String,
    pub(super) verb: String,
    pub(super) object: String,
    /// A step is named; none while the agent only thinks, and while it's silent.
    pub(super) running: bool,
    pub(super) phase: &'static str,
    pub(super) look: Look,
    pub(super) kind: Kind,
    pub(super) timed: Option<Timed>,
    /// How often the turn has nodded, for an app from before the kinds of work.
    pub(super) nods: u32,
    pub(super) steps: u32,
    /// Several steps in a row didn't work, and none has since.
    pub(super) failing: bool,
}

#[derive(Clone, Debug)]
struct Shown {
    /// None: several quick ones of a kind.
    of: Option<Of>,
    /// The step it was first said of.
    key: String,
    words: Words,
    began: Instant,
    /// When it ended, or the agent went on without it.
    over: Option<Instant>,
}

impl Shown {
    fn of(step: &Step) -> Self {
        Self { of: Some(step.of.clone()), key: step.of.key().to_owned(), words: step.words.clone(), began: step.began, over: None }
    }

    /// Until when it's said.
    fn until(&self) -> Option<Instant> {
        // (Trying again, or waiting for something: false as soon as it's over.)
        let passes = self.of.as_ref().is_some_and(Of::passes);
        self.over.map(|over| if passes { over } else { over + STAYS })
    }
}

/// Quick steps of a kind, one after the other.
#[derive(Clone, Debug)]
struct Run {
    work: Work,
    kind: Kind,
    began: Instant,
    last: Instant,
    /// When the last of them ended.
    ended: Instant,
    several: bool,
}

impl Run {
    /// Looking through things is one, whether by reading or by searching.
    fn goes_on(&self, words: &Words, began: Instant) -> bool {
        let looks = |kind| matches!(kind, Kind::Reading | Kind::Searching | Kind::Web);
        began <= self.last + STAYS && (self.work == words.work || looks(self.kind) && looks(words.kind))
    }
}

#[derive(Debug, Default)]
pub(super) struct Pace {
    /// None: it thinks.
    shown: Option<Shown>,
    run: Option<Run>,
    /// When its words last changed, and its kind of work.
    at: Option<Instant>,
    kind_at: Option<Instant>,
    /// Since when it thinks.
    thinks: Option<Instant>,
    nods: u32,
    steps: u32,
    /// The steps that ended since those were last told, whether any ended well, and when that was.
    more: u32,
    nod: bool,
    told: Option<Instant>,
    /// When it last moved on.
    moved: Option<Instant>,
}

impl Pace {
    /// Moves on to what's to be said `now`.
    pub(super) fn step(&mut self, evidence: &mut Evidence, now: Instant) {
        self.moved = Some(now);
        if evidence.heard && self.shown.is_none() && self.thinks.is_none() {
            (self.thinks, self.kind_at) = (Some(now), Some(now));
        }
        if let Some(shown) = self.shown.as_mut().filter(|shown| shown.over.is_none() && shown.of.is_some())
            && !evidence.steps.iter().any(|step| Some(&step.of) == shown.of.as_ref() && step.holds())
        {
            shown.over = Some(now);
        }
        self.count(evidence, now);
        let next = self.next(evidence, now);
        let (words, kind) = (|shown: &Option<Shown>| shown.as_ref().map(|shown| (shown.words.verb.clone(), shown.words.object.clone())), |shown: &Option<Shown>| shown.as_ref().map_or(Kind::Thinking, |shown| shown.words.kind));
        let same = kind(&next) == kind(&self.shown);
        if words(&next) == words(&self.shown) {
            // (Another step of the same words: nothing new to say.)
            self.shown = match (next, self.shown.take()) {
                (Some(next), Some(shown)) if next.of != shown.of => Some(Shown { key: shown.key, began: shown.began, ..next }),
                (next, _) => next,
            };
        } else if self.at.is_none_or(|at| now >= at + HOLD) && (same || self.kind_at.is_none_or(|at| now >= at + KIND_HOLD)) {
            self.at = Some(now);
            if !same {
                self.kind_at = Some(now);
            }
            self.thinks = next.is_none().then_some(now);
            self.shown = next;
        }
        if self.more > 0 && self.told.is_none_or(|told| now >= told + HOLD) {
            self.told = Some(now);
            self.steps += std::mem::take(&mut self.more);
            self.nods += u32::from(std::mem::take(&mut self.nod));
        }
    }

    /// Takes the steps that ended since out of `evidence`.
    fn count(&mut self, evidence: &mut Evidence, now: Instant) {
        let quick = |step: &Step| matches!(step.of, Of::Tool(_)) && !step.plan;
        if let Some(run) = &mut self.run
            && evidence.steps.iter().any(|step| quick(step) && step.holds() && run.goes_on(&step.words, step.began))
        {
            run.last = now;
        }
        evidence.steps.retain(|step| {
            let Some(well) = step.ended else { return true };
            if step.counts {
                self.more += 1;
                self.nod |= well;
            }
            if quick(step) {
                let Words { kind, work, .. } = step.words;
                self.run = Some(match self.run.take().filter(|run| run.goes_on(&step.words, step.began)) {
                    Some(run) => Run { work, kind, last: now, ended: now, several: true, ..run },
                    None => Run { work, kind, began: step.began, last: now, ended: now, several: false },
                });
            }
            false
        });
    }

    /// What's to be said now, if its words may change.
    fn next(&self, evidence: &Evidence, now: Instant) -> Option<Shown> {
        if let Some(step) = Self::longest(evidence, now) {
            return Some(Shown::of(step));
        }
        if let Some(run) = self.run.as_ref().filter(|run| run.several && now >= run.began + NAMED && now < run.last + STAYS)
            // (A step just named was the last of them: one under way since may be named itself.)
            && self.shown.as_ref().is_none_or(|shown| shown.of.is_none() || shown.over.is_none_or(|over| run.ended > over))
        {
            return Some(Shown { of: None, key: "several".to_owned(), words: Words { kind: run.kind, ..run.work.words() }, began: run.began, over: None });
        }
        self.shown.clone().filter(|shown| shown.until().is_some_and(|until| now < until))
    }

    /// Which step under way the line is to name: the tool that has run longest, unless the agent
    /// itself went on to something since (it writes, or tries again).
    fn longest(evidence: &Evidence, now: Instant) -> Option<&Step> {
        let named = |step: &&Step| step.holds() && now >= step.began + NAMED;
        let (tools, own): (Vec<&Step>, Vec<&Step>) = evidence.steps.iter().filter(named).partition(|step| matches!(step.of, Of::Tool(_)));
        let tool = tools.into_iter().min_by_key(|step| (step.words.kind == Kind::Waiting, step.began));
        let own = own.into_iter().max_by_key(|step| step.began);
        own.filter(|own| tool.is_none_or(|tool| own.began > tool.began)).or(tool)
    }

    pub(super) fn line(&self, evidence: &Evidence, now: Instant) -> Line {
        let line = |step: &str, words: Words| Line {
            group: words.work,
            step: step.to_owned(),
            verb: words.verb,
            object: words.object,
            running: false,
            phase: "thinking",
            look: Look::Think,
            kind: words.kind,
            timed: None,
            nods: self.nods,
            steps: self.steps,
            failing: evidence.failing(),
        };
        if let Some(asks) = evidence.asks_you() {
            let words = match asks {
                Asks::Answer => Work("Needs", "your answer").words(),
                Asks::Ok => Words { kind: Kind::Ok, ..Work("Needs", "your OK").words() },
            };
            return Line { phase: "you", look: Look::You, ..line("ask", words) };
        }
        if let Some(minutes) = evidence.quiet(now) {
            let words = Words { object: format!("for {minutes} min"), ..Work("No word", "").words() };
            return Line { phase: "quiet", look: Look::Shut, ..line("quiet", words) };
        }
        let Some(shown) = &self.shown else {
            let look = if evidence.heard { Look::Think } else { Look::Start };
            let timed = Some(Timed { since: self.thinks.unwrap_or(evidence.since), from: LONG });
            return Line { look, timed, ..line("thinking", Work("Thinking", "").words()) };
        };
        let counts_itself = shown.words.kind == Kind::Waiting && shown.words.object.starts_with(|c: char| c.is_ascii_digit());
        Line {
            running: true,
            phase: if shown.of == Some(Of::Text) { "writing" } else { "running" },
            look: if shown.words.kind == Kind::Thinking { Look::Think } else { Look::Work },
            timed: Some(Timed { since: shown.began, from: if counts_itself { LONG_WAIT } else { LONG } }),
            ..line(&shown.key, shown.words.clone())
        }
    }

    /// When the line may change next, with nothing new heard.
    pub(super) fn due(&self, evidence: &Evidence) -> Option<Instant> {
        let steps = evidence.steps.iter().filter(|step| step.holds()).map(|step| step.began + NAMED);
        let run = self.run.iter().filter(|run| run.several).flat_map(|run| [run.began + NAMED, run.last + STAYS]);
        let shown = self.shown.as_ref().and_then(Shown::until);
        let free = [self.at.map(|at| at + HOLD), self.kind_at.map(|at| at + KIND_HOLD), self.told.filter(|_| self.more > 0).map(|at| at + HOLD)];
        // (What was due by then has been looked at.)
        steps.chain(run).chain(shown).chain(free.into_iter().flatten()).filter(|at| self.moved.is_none_or(|moved| *at > moved)).min()
    }
}
