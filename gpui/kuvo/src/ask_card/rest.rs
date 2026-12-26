//! When a card can't be answered, and what it says then: an answer that didn't go, a computer
//! that's away, and an ask that's no longer waiting while the person is at it. The card stays with
//! everything in it.
use super::*;
use kuvo_ui::AskFrame;

/// What went wrong, in plain words, and word for word (`technical`) for whoever wants it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Failed {
    pub words: String,
    pub technical: Option<String>,
}

impl From<String> for Failed {
    fn from(words: String) -> Self {
        Self { words, technical: None }
    }
}

impl AskCard {
    /// The computer that asks, and why it can't be answered now, if it can't.
    pub fn on_computer(&mut self, name: Option<String>, away: Option<String>, cx: &mut Context<Self>) {
        if (&self.computer, &self.away) != (&name, &away) {
            let renamed = self.computer != name;
            (self.computer, self.away) = (name, away);
            if renamed && self.project_folder().is_some() { self.refresh_project(cx); }
            cx.notify();
        }
    }

    /// Nothing can be answered here now.
    pub(super) fn rests(&self) -> bool {
        self.away.is_some() || self.is_taken_back()
    }

    /// Nothing can be pressed: an answer is on its way, or none can be.
    pub(super) fn still(&self) -> bool {
        self.answering.is_some() || self.rests()
    }

    pub(super) fn is_taken_back(&self) -> bool {
        self.taken_back.is_some() && self.taken_back.as_deref() == self.place.shown() || self.untold().is_some()
    }

    fn untold(&self) -> Option<&Untold> {
        self.untold.iter().find(|untold| Some(untold.ask.as_str()) == self.place.shown())
    }

    /// Why an answer didn't go. A computer that wasn't reached can't say so itself.
    pub(super) fn unanswered_for(&self, error: &kuvo_box::Error) -> Failed {
        use kuvo_box::Error;
        match error {
            Error::Unreachable(why) | Error::NotRunning(why) => Failed {
                words: format!("{} can’t be reached, so your answer didn’t go.", self.computer.as_deref().unwrap_or("This computer")),
                technical: Some(why.clone()).filter(|why| !why.trim().is_empty()),
            },
            error => {
                // COMPAT(2027-03-11): a box before `answerFailed` doesn't; goes with the app's other old-box fallbacks.
                let said = self.client.answer_failed().unwrap_or_else(|| "The answer didn’t go".into());
                Failed { words: format!("{said}. {error}"), technical: None }
            }
        }
    }

    /// An ask the person is at stays as it goes from the list (answered elsewhere, or taken back),
    /// so nothing disappears under their pointer. Any other just goes.
    pub(super) fn keep_taken_back(&mut self, was: Vec<Ask>, whole: bool) {
        let shown = self.place.shown().map(str::to_owned);
        self.taken_back = None;
        let at_it = whole && !self.folded && (self.pointed || self.keys_in);
        let Some(shown) = shown.filter(|shown| at_it && self.answering.as_ref() != Some(shown)) else { return };
        if self.asks.iter().any(|ask| *ask.id() == shown) { return; }
        let Some(at) = was.iter().position(|ask| *ask.id() == shown) else { return };
        let ask = was.into_iter().nth(at).expect("found there");
        self.asks.insert(at.min(self.asks.len()), ask);
        self.as_told = false;
        self.taken_back = Some(shown);
    }

    /// The person is at it, as the pointer or the keyboard would say (for tests and pictures).
    #[cfg(feature = "stand-in")]
    pub fn look_at(&mut self, on: bool) {
        self.pointed = on;
    }

    pub(super) fn close_taken_back(&mut self, cx: &mut Context<Self>) {
        let untold = self.place.shown().map(str::to_owned).filter(|ask| self.untold.iter_mut().any(|untold| {
            untold.closed |= untold.ask == *ask;
            untold.ask == *ask
        }));
        if let Some(ask) = untold.or_else(|| self.taken_back.take()) {
            self.drop_ask(&ask, cx);
            cx.notify();
        }
    }

    /// What its foot says before anything else: why the last answer didn't go, or why none can now.
    /// Whether it said anything.
    pub(super) fn with_trouble(&self, frame: AskFrame) -> (AskFrame, bool) {
        if let Some(untold) = self.untold() {
            (frame.failed(untold.words.clone(), None::<String>), true)
        } else if self.is_taken_back() {
            (frame.said(None, "It was answered elsewhere or taken back."), true)
        } else if let Some(why) = &self.away {
            (frame.said(Some(kuvo_ui::Tone::Warning), why.clone()), true)
        } else if let Some(failed) = self.failure() {
            (frame.failed(failed.words, failed.technical), true)
        } else {
            (frame, false)
        }
    }

    /// Its foot's words: what's in the way, else what an answer does and how long it's waited for.
    pub(super) fn with_words(&self, frame: AskFrame, shown: &Shown) -> AskFrame {
        let (frame, said) = self.with_trouble(frame);
        if said { return frame; }
        let until = shown.until.map(|until| format!("The page waits until {}.", crate::time::clock_after(until)));
        let words: Vec<String> = until.into_iter().chain(shown.note.clone()).collect();
        if words.is_empty() { frame } else { frame.said(None, words.join(" ")) }
    }

    /// Whether the yes named `press` is what didn't go: pressed again, it's tried again.
    pub(super) fn tries_again(&self, press: &str) -> bool {
        self.failure().is_some() && !self.rests() && self.failed_press.as_deref() == Some(press)
    }
}
