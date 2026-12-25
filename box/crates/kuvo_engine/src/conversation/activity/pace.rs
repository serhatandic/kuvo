//! When the line changes, and what it says then. A turn does something new many times a second, and
//! a line that followed it all would only flicker:
//!
//! - its words stay at least [`HOLD`];
//! - a step under way is said once it has lasted [`LATE`]; a quicker one only as done;
//! - of several under way, the one that has run longest is said, with its own time, and what begins
//!   and ends beside it only nods: a line on the newest would hide what the turn waits for;
//! - of several done waiting their turn, the last is said, and several of a kind as one ("Read 4
//!   files");
//! - a step that ends while the line says it turns to what was done, and stays so until the next;
//! - one the agent went on without, as it does something else now, is left with no word of its end
//!   until that comes;
//! - one that failed is always said, before what else waits;
//! - a step counts, and nods if it ended well, once the line has had its turn to say it: several at
//!   once nod once, and are told once;
//! - what needs you is said at once. (So is a turn's end: its line goes with it.)

use std::time::Duration;

use tokio::time::Instant;

use super::evidence::{Evidence, Of, Step};
use crate::conversation::live_words::{End, Words, Work};

pub(super) const HOLD: Duration = Duration::from_millis(1200);
pub(super) const LATE: Duration = Duration::from_millis(250);
/// How long its eyes stay on a step that has just ended, and how long thinking lasts before it's
/// said or they look up for it: a glance between two steps says nothing.
const LOOKED: Duration = Duration::from_millis(550);
const THINKS: Duration = Duration::from_millis(400);
/// From when a time is said, and for what says itself how long it takes ("Waiting 30 s").
pub(super) const LONG: Duration = Duration::from_secs(10);
const LONG_WAIT: Duration = Duration::from_secs(90);
/// Between steps, what a time will say isn't told before it's nearly due: a turn of quick steps
/// would tell it anew at every one.
const NEARLY: Duration = Duration::from_secs(5);

/// Where a bot's eyes are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Look {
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

/// What follows the words once it has been a while.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Timed {
    /// "thinking {}", its time where the braces are.
    pub(super) words: String,
    pub(super) since: Instant,
    /// How long it has to have been to be said.
    pub(super) from: Duration,
}

/// The line, as it stands.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    /// Fixed words only. The private step id, verb and object never go to a group.
    pub(super) group: (&'static str, &'static str),
    /// Which step it's about: the same one's words only turn from doing to done.
    pub(super) step: String,
    pub(super) verb: String,
    pub(super) object: String,
    pub(super) running: bool,
    pub(super) phase: &'static str,
    pub(super) look: Look,
    /// What follows the words at once ("failed").
    pub(super) note: Option<String>,
    /// Said in the note's place.
    pub(super) timed: Option<Timed>,
    /// How often the turn has nodded.
    pub(super) nods: u32,
    pub(super) steps: u32,
}

#[derive(Clone, Debug)]
struct Shown {
    of: Of,
    words: Words,
    began: Instant,
    ended: Option<End>,
}

impl Shown {
    fn of(step: &Step) -> Self {
        Self { of: step.of.clone(), words: step.words.clone(), began: step.began, ended: step.ended }
    }
}

#[derive(Debug, Default)]
pub(super) struct Pace {
    shown: Option<Shown>,
    /// The last thing done that was said: what only passes gives way to it.
    last: Option<Shown>,
    /// When its words last changed.
    at: Option<Instant>,
    /// When its eyes were last sent to it.
    looked: Option<Instant>,
    nods: u32,
    steps: u32,
    /// The steps that ended since those were last told, whether any ended well, and when that was.
    more: u32,
    nod: bool,
    told: Option<Instant>,
}

impl Pace {
    /// Moves on to what's to be said `now`.
    pub(super) fn step(&mut self, evidence: &mut Evidence, now: Instant) {
        let mut over = false;
        if let Some(shown) = self.shown.as_mut().filter(|shown| shown.ended.is_none()) {
            match evidence.steps.iter_mut().find(|step| step.of == shown.of) {
                Some(step) => {
                    *shown = Shown::of(step);
                    step.seen = true;
                    // (The agent went on without it: its words go, and nothing says it's done.)
                    over = step.ended.is_none() && !step.holds();
                }
                // (Its turn went on in another without it.)
                None => over = true,
            }
            if shown.of.passes() {
                over |= shown.ended.take().is_some();
            } else if shown.ended.is_some() {
                self.last = Some(shown.clone());
                (self.at, self.looked) = (Some(now), Some(now));
            }
        }
        let running = self.shown.as_ref().is_some_and(|shown| shown.ended.is_none()) && !over;
        let waits: Vec<usize> = (0..evidence.steps.len())
            .filter(|at| {
                let step = &evidence.steps[*at];
                !step.seen && (step.ended.is_some() || !step.aside && now >= step.began + LATE)
            })
            .collect();
        let open = |at: &usize| evidence.steps[*at].ended.is_none();
        let bad = |at: &usize| evidence.steps[*at].ended.filter(|end| end.note().is_some());
        let failed = waits.iter().rev().find_map(bad);
        let longest = Self::longest(evidence, now);
        let stays = running && longest.is_some_and(|at| self.says(&evidence.steps[at]));
        let next = longest.or_else(|| waits.iter().copied().rev().find(open));
        if stays && failed.is_none() {
            // (Its words stay: what else ran beside it is only counted.)
            if self.at.is_none_or(|at| now >= at + HOLD) {
                waits.into_iter().for_each(|at| evidence.steps[at].seen = true);
            }
        } else if self.at.is_none_or(|at| now >= at + HOLD) && (next.is_some() || !waits.is_empty() || over) {
            self.at = Some(now);
            let mut said = waits.clone();
            if let Some(end) = failed {
                let alike: Vec<usize> = waits.iter().copied().filter(|at| bad(at) == Some(end)).collect();
                let mut shown = Shown::of(&evidence.steps[alike[alike.len() - 1]]);
                if alike.len() > 1 {
                    shown.words = Words::new("", "", format!("{} steps", alike.len()));
                }
                // (What still runs, or ended otherwise, has its turn after it.)
                said.retain(|at| !open(at) && (bad(at).is_none() || bad(at) == Some(end)));
                self.looked = Some(now);
                self.last = Some(shown.clone());
                self.shown = Some(shown);
            } else if let Some(next) = next {
                self.shown = Some(Shown::of(&evidence.steps[next]));
            } else if let Some(last) = waits.last() {
                let mut shown = Shown::of(&evidence.steps[*last]);
                let all: Vec<&Words> = waits.iter().map(|at| &evidence.steps[*at]).filter(|step| step.ended == shown.ended).map(|step| &step.words).collect();
                if let Some(together) = Words::together(&all) {
                    shown.words = together;
                }
                self.looked = Some(now);
                self.last = Some(shown.clone());
                self.shown = Some(shown);
            } else {
                self.shown = self.last.clone();
            }
            said.into_iter().for_each(|at| evidence.steps[at].seen = true);
        }
        evidence.steps.retain(|step| {
            let over = step.ended.filter(|_| step.seen);
            if let Some(end) = over {
                self.more += u32::from(step.counts);
                self.nod |= matches!(step.of, Of::Tool(_)) && end.well();
            }
            over.is_none()
        });
        if (self.more > 0 || self.nod) && self.owed().is_none_or(|at| now >= at) {
            self.told = Some(now);
            self.steps += std::mem::take(&mut self.more);
            // (Nothing nods at a failure.)
            let failed = self.at == Some(now) && self.shown.as_ref().is_some_and(|shown| shown.ended.is_some_and(|end| end.note().is_some()));
            self.nods += u32::from(std::mem::take(&mut self.nod) && !failed);
        }
    }

    fn says(&self, step: &Step) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.of == step.of)
    }

    /// Which step under way the line is to name: the tool that has run longest, unless the agent
    /// itself went on to something since (it writes, or tries again).
    fn longest(evidence: &Evidence, now: Instant) -> Option<usize> {
        let steps = &evidence.steps;
        let under_way = |tool: bool| {
            (0..steps.len()).filter(move |at| {
                let step = &steps[*at];
                matches!(step.of, Of::Tool(_)) == tool && step.holds() && (step.seen || now >= step.began + LATE)
            })
        };
        let tool = under_way(true).min_by_key(|at| steps[*at].began);
        let own = under_way(false).max_by_key(|at| steps[*at].began);
        own.filter(|own| tool.is_none_or(|tool| steps[*own].began > steps[tool].began)).or(tool)
    }

    /// When the steps that ended since are told: with the next words, or once the last were long
    /// enough ago. None where there's nothing to wait for.
    fn owed(&self) -> Option<Instant> {
        self.told.filter(|told| self.at.is_none_or(|at| at <= *told)).map(|told| told + HOLD)
    }

    pub(super) fn line(&self, evidence: &Evidence, now: Instant) -> Line {
        let timed = |words: &str, since, from| Some(Timed { words: words.to_owned(), since, from });
        let line = |step: &str, verb: &str, object: &str| Line {
            group: ("Working", ""),
            step: step.to_owned(),
            verb: verb.to_owned(),
            object: object.to_owned(),
            running: false,
            phase: "did",
            look: Look::Work,
            note: None,
            timed: None,
            nods: self.nods,
            steps: self.steps,
        };
        if evidence.waits_for_you() {
            return Line { group: ("", "Needs your answer"), phase: "you", look: Look::You, ..line("ask", "", "Needs your answer") };
        }
        let quiet = evidence.quiet(now);
        let running = quiet.is_none() && self.shown.as_ref().is_some_and(|shown| shown.ended.is_none());
        let idle = !evidence.steps.iter().any(Step::holds);
        let mut said = match &self.shown {
            None => {
                let look = if evidence.thinks.is_some() { Look::Think } else { Look::Start };
                Line { group: ("Thinking", ""), phase: "thinking", look, timed: timed("{}", evidence.since, LONG), ..line("thinking", "Thinking", "") }
            }
            Some(shown) => {
                let (verb, object) = shown.words.parts(shown.ended);
                let bad = shown.ended.and_then(End::note);
                let mut said = line(shown.of.key(), verb, object);
                let done = matches!(shown.ended, Some(End::Did | End::Ended(_) | End::Unsure | End::Left));
                said.group = match shown.of {
                    Of::Tool(_) => {
                        let Work(doing, did, object) = shown.words.work.unwrap_or(Work("Using", "Used", "a tool"));
                        (if shown.ended == Some(End::Left) && object == "a command" { "Started" } else if done { did } else { doing }, object)
                    }
                    Of::Text => ("Writing", ""),
                    Of::Summary => (if done { "Summarized" } else { "Summarizing" }, ""),
                    Of::Retry => ("Trying again", ""),
                    Of::Held => ("Waiting", ""),
                };
                if running {
                    let counts_itself = verb == "Waiting" && object.starts_with(|c: char| c.is_ascii_digit());
                    said.running = true;
                    said.phase = if shown.of == Of::Text { "writing" } else { "running" };
                    said.timed = timed("{}", shown.began, if counts_itself { LONG_WAIT } else { LONG });
                } else {
                    let ago = if evidence.flows { "thinking {}" } else { "{} ago" };
                    said.note = bad.map(str::to_owned);
                    if idle && now >= evidence.since + NEARLY {
                        said.timed = timed(&bad.map_or_else(|| ago.to_owned(), |bad| format!("{bad}, {ago}")), evidence.since, LONG);
                    }
                    let up = evidence.thinks.is_some_and(|at| now >= at + THINKS) && self.looked.is_none_or(|at| now >= at + LOOKED);
                    said.look = if up { Look::Think } else { Look::Work };
                }
                said
            }
        };
        if let Some(minutes) = quiet {
            said.phase = "quiet";
            said.look = Look::Shut;
            said.note = Some(format!("no word for {minutes} min"));
            said.timed = None;
        }
        said
    }

    /// When the line may change next, with nothing new heard.
    pub(super) fn due(&self, evidence: &Evidence, now: Instant) -> Option<Instant> {
        let free = self.at.map_or(now, |at| at + HOLD);
        let running = self.shown.as_ref().is_some_and(|shown| shown.ended.is_none() && evidence.steps.iter().any(|step| step.of == shown.of && step.holds()));
        let steps = evidence.steps.iter().filter_map(|step| match (step.seen, step.ended) {
            (false, Some(_)) => Some(free),
            (false, None) => (!step.aside).then(|| free.max(step.began + LATE)),
            (true, _) => None,
        });
        // (One it goes to, or back to.)
        let longest = Self::longest(evidence, now).filter(|at| !running || !self.says(&evidence.steps[*at])).map(|_| free);
        let over = self.shown.as_ref().is_some_and(|shown| shown.ended.is_none()) && !running;
        let eyes = evidence.thinks.filter(|_| !running).map(|at| (at + THINKS).max(self.looked.map_or(now, |at| at + LOOKED)));
        let nearly = self.shown.is_some().then_some(evidence.since + NEARLY);
        let owed = self.owed().filter(|_| self.more > 0 || self.nod);
        steps.chain(longest).chain(over.then_some(free)).chain(owed).chain(eyes.into_iter().chain(nearly).filter(|at| *at > now)).min()
    }
}
