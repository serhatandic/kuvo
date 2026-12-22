//! When the line may change. A turn does something new many times a second, and a line that
//! followed it all would only flicker:
//!
//! - what's shown stays at least [`HOLD`];
//! - something new is shown once it has lasted ([`settle`]), so a quick read never is;
//! - behind for [`BEHIND`] (a run of quick steps), it shows the last thing really done rather than
//!   the pause between two;
//! - what needs you is shown at once. (So is a turn's end: its line goes with it.)

use std::time::Duration;

use tokio::time::Instant;

use super::Phase;

pub(super) const HOLD: Duration = Duration::from_millis(1200);
pub(super) const BEHIND: Duration = Duration::from_secs(2);
/// How long ago the last real step may have ended to be shown.
const RECENT: Duration = Duration::from_secs(1);

/// How long a phase has to last before it's shown. The pauses between steps take longer: they're
/// nothing to read while the next is a moment away.
fn settle(phase: Phase) -> Duration {
    Duration::from_millis(if matches!(phase, Phase::Waiting | Phase::Preparing) { 1200 } else { 400 })
}

/// Whether the agent really did it, rather than paused or said nothing.
fn real(phase: Phase) -> bool {
    !matches!(phase, Phase::Waiting | Phase::Preparing | Phase::Quiet(_))
}

#[derive(Clone, Copy, Debug)]
struct Step {
    phase: Phase,
    /// As the agent began it.
    began: Instant,
}

#[derive(Debug)]
pub(super) struct Pace {
    shown: Step,
    shown_at: Instant,
    /// When what's shown was last what's done; none while it is.
    was_true: Option<Instant>,
    now: Step,
    now_at: Instant,
    /// The last thing really done, and when it ended.
    real: Option<(Step, Instant)>,
}

impl Pace {
    pub(super) fn new(phase: Phase, began: Instant, now: Instant) -> Self {
        let step = Step { phase, began };
        Self { shown: step, shown_at: now, was_true: None, now: step, now_at: now, real: None }
    }

    pub(super) fn shown(&self) -> (Phase, Instant) {
        (self.shown.phase, self.shown.began)
    }

    /// What's done now.
    pub(super) fn tell(&mut self, phase: Phase, began: Instant, now: Instant) {
        if phase != self.now.phase {
            if real(self.now.phase) {
                self.real = Some((self.now, now));
            }
            if self.now.phase == self.shown.phase {
                self.was_true = Some(now);
            }
            self.now_at = now;
        }
        self.now = Step { phase, began };
        if phase == self.shown.phase {
            self.shown = self.now;
            self.was_true = None;
        } else if phase == Phase::You {
            self.show(self.now, None, now);
        }
    }

    /// `ended`: when `step` ended, where it isn't what's done now.
    fn show(&mut self, step: Step, ended: Option<Instant>, now: Instant) {
        if step.phase != self.shown.phase {
            self.shown_at = now;
        }
        self.shown = step;
        self.was_true = ended;
    }

    pub(super) fn step(&mut self, now: Instant) {
        if self.due().is_none_or(|at| at > now) {
            return;
        }
        let recent = self.real
            .filter(|_| now < self.settled())
            .filter(|(_, ended)| now.saturating_duration_since(*ended) < RECENT);
        match recent {
            Some((step, ended)) => self.show(step, Some(ended), now),
            None => self.show(self.now, None, now),
        }
    }

    fn settled(&self) -> Instant {
        self.now_at + settle(self.now.phase)
    }

    /// When the line may change next, with nothing new to tell.
    pub(super) fn due(&self) -> Option<Instant> {
        Some((self.shown_at + HOLD).max(self.settled().min(self.was_true? + BEHIND)))
    }
}
