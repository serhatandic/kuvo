//! When the line of a bot that works by itself comes and goes. Nobody waits for it, so it
//! never flashes: it comes once the turn has lasted a moment, and stays long enough to be read,
//! also from one such turn to the next. What you write has its line at once, in the same place.

use std::time::{Duration, Instant};

use gpui::{Context, SharedString, Task};

use super::ConversationView;
use crate::entries::{Entry, WorkingRoom};

/// How long a turn has to last for its line to come.
const LASTS: Duration = Duration::from_secs(2);
/// How long the line stays once it's shown, and after its turn's end.
const STAYS: Duration = Duration::from_secs(1);
const LINGERS: Duration = Duration::from_millis(400);

#[derive(Default)]
pub(super) struct Alone {
    /// The bot is at work by itself, as its box last said, and why.
    pub(super) unasked: bool,
    pub(super) why: Option<SharedString>,
    /// It was heard doing nothing here: a turn after that has only just begun.
    pub(super) rested: bool,
    /// The line of the turn under way as it was last read, also while it isn't shown yet.
    line: Option<(Entry, u64)>,
    phase: Phase,
    /// Its line is still to come, and it wakes with it.
    wakes: bool,
    /// Draws it again when that changes with nothing new read.
    due: Option<(Instant, Task<()>)>,
}

#[derive(Default)]
enum Phase {
    #[default]
    None,
    Waits { until: Instant },
    Shows { since: Instant },
    /// Its turn is over: `line` as it was.
    Goes { since: Instant, until: Instant, line: Box<(Entry, u64)> },
}

impl ConversationView {
    /// Notes the line `rows` end with, as they were read.
    pub(super) fn note_line(&mut self, rows: &[Entry], revisions: &[u64]) {
        self.alone.line = rows.last().zip(revisions.last()).filter(|(row, _)| matches!(row, Entry::Working(_))).map(|(row, revision)| (row.clone(), *revision));
    }

    /// The rows shown as they were read: without yours on their way, and with the line of the
    /// turn under way only.
    pub(super) fn rows_read(&self) -> (Vec<Entry>, Vec<u64>) {
        self.entries.iter().zip(&self.revisions)
            .filter(|(entry, _)| !matches!(entry, Entry::Outgoing { .. } | Entry::Working(_)))
            .map(|(entry, revision)| (entry.clone(), *revision))
            .chain(self.alone.line.clone())
            .unzip()
    }

    /// The line at the end of `rows` with why, while the bot is at work by itself and nothing
    /// of yours is on its way to it, or taken away or kept while it comes or goes.
    pub(super) fn quiet_line(&mut self, rows: &mut Vec<Entry>, revisions: &mut Vec<u64>, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let was = std::mem::take(&mut self.alone.phase);
        // (Earlier messages are shown: the line is at the end of the newest.)
        if self.bot.is_none() || self.back.is_some() {
            self.alone.due = None;
            return;
        }
        let yours = rows.iter().any(|row| matches!(row, Entry::Outgoing { failed: None, .. }));
        let mut due = None;
        self.alone.phase = if let Some(Entry::Working(live)) = rows.last_mut() {
            let phase = match was {
                _ if !self.alone.unasked => Phase::None,
                Phase::Shows { since } | Phase::Goes { since, .. } => Phase::Shows { since },
                Phase::Waits { until } if now < until && !yours => Phase::Waits { until },
                // (Its line is there already, or it was at work before this was opened.)
                Phase::None if self.alone.rested && !yours && !matches!(self.entries.last(), Some(Entry::Working(_))) => Phase::Waits { until: now + LASTS },
                _ => Phase::Shows { since: now },
            };
            match &phase {
                Phase::Waits { until } => {
                    // (Its room opens just before, so that what's above doesn't jump.)
                    let opens = *until - WorkingRoom::SETTLE;
                    if now >= opens {
                        self.working_room.open(opens);
                    }
                    self.alone.wakes = true;
                    due = Some(if now < opens { opens } else { *until });
                    rows.pop();
                    revisions.pop();
                }
                // (An older computer doesn't say why.)
                Phase::Shows { .. } if !yours => {
                    live.why = Some(self.alone.why.clone().unwrap_or_else(|| "Working on its own".into()));
                    // (Nobody wrote to it: it woke by itself.)
                    if std::mem::take(&mut self.alone.wakes) {
                        self.stage.play(kuvo_ui::bot::Moment::Wakes, cx);
                    }
                }
                _ => {}
            }
            phase
        } else {
            let phase = match was {
                Phase::Shows { since } => match self.entries.last().zip(self.revisions.last()) {
                    Some((line @ Entry::Working(live), revision)) if live.why.is_some() =>
                        Phase::Goes { since, until: (since + STAYS).max(now + LINGERS), line: Box::new((line.clone(), *revision)) },
                    _ => Phase::None,
                },
                goes => goes,
            };
            match phase {
                Phase::Goes { until, ref line, .. } if now < until && !yours => {
                    due = Some(until);
                    rows.push(line.0.clone());
                    revisions.push(line.1);
                    phase
                }
                _ => Phase::None,
            }
        };
        if !matches!(self.alone.phase, Phase::Waits { .. }) {
            self.working_room.stays_empty(now);
        }
        if self.alone.due.as_ref().map(|(at, _)| *at) != due {
            self.alone.due = due.map(|at| (at, cx.spawn(async move |this, cx| {
                cx.background_executor().timer(at.saturating_duration_since(now)).await;
                this.update(cx, |this, cx| {
                    this.alone.due = None;
                    this.show_outgoing(cx);
                })
                .ok();
            })));
        }
    }
}
