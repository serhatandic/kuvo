//! When a request's starter is told of it: at its first turn's end, with what still runs then, and
//! once more, with all it said since, at the first end with nothing left running. Between them the
//! request is open (`told::Open`): looked at again as what it left running changes, once it's been
//! quiet for a while, and as the box starts.

use std::{sync::atomic::Ordering, time::Duration};

use kuvo_engine::BotEngine;
use tokio::time::Instant;

use super::{
    Watcher,
    background::Running,
    held::AGAIN,
    started_by,
    told::{ENGINE, Open, now},
    turns::{self, Request},
    wakes_of,
};

/// How long a session that said something since its last report is quiet, with something still
/// running, before that's sent without waiting for its end (ms).
pub const QUIET: u64 = 30 * 60_000;
/// How long after what it left running ended a session may still go on by itself: longer than any
/// coding agent takes to begin that turn (Claude Code: 5 s, then as its process next listens).
pub const OVER: Duration = Duration::from_secs(12);
/// How long after the box started what a session left running may still be on its way to being
/// listed, as its agent's process is taken up again.
pub const AFTER_START: Duration = Duration::from_secs(15);
/// How soon a session that couldn't be read is looked at again.
const UNREAD: Duration = Duration::from_secs(10);
/// How long changes to what's left running are gathered before the open requests are looked at.
const CHANGED: Duration = Duration::from_secs(1);

/// A final report with nothing in it: what was left running ended, and began no turn.
pub const NOTHING_MORE: &str = "What it had left running has ended. It said nothing after its last report.";

/// Whether to tell a request's starter of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Due {
    Now,
    /// Looked at again then (ms).
    At(u64),
    /// Nothing more to tell: it's finished.
    Never,
}

/// Whether a request whose latest turn ended is told now. `open`: what was told of before, if it
/// was; `running`: what it left running; `yours`: the user began its latest turn.
fn due(request: &Request, open: Option<&Open>, running: Option<&Running>, yours: bool, now: u64) -> Due {
    let Some(running) = running else {
        return Due::Now;
    };
    let first = open.is_none_or(|open| open.request != request.id || open.at.is_none());
    if first && !yours {
        return Due::Now;
    }
    if request.report().is_none() {
        return Due::At(running.until());
    }
    let ended = request.last_end.as_ref().map(|end| end.at);
    let last = ended.max(open.and_then(|open| open.at)).unwrap_or(0);
    let quiet = last.saturating_add(QUIET);
    if now >= quiet { Due::Now } else { Due::At(quiet) }
}

impl Watcher {
    /// As `due`, of `session` now.
    pub(super) async fn due(
        &self,
        engine: &BotEngine,
        session: &str,
        request: &Request,
        open: Option<&Open>,
        running: Option<&Running>,
        yours: bool,
    ) -> Due {
        let at = now();
        if running.is_some() {
            self.inner.over_since.lock().expect("over since").remove(session);
            return due(request, open, running, yours, at);
        }
        let in_a_while = |rest: Duration| Due::At(at.saturating_add(rest.as_millis() as u64));
        let reported = open.is_some_and(|open| open.at.is_some());
        if reported
            && let Some(rest) = AFTER_START.checked_sub(self.inner.started.elapsed())
        {
            return in_a_while(rest);
        }
        // (No turn of it ended since its last report.)
        if !reported || request.last_end.is_some() {
            return Due::Now;
        }
        // (It runs still, past how long it counts: a server left up isn't news as it's let go of.)
        if engine.left_running(session).await.is_some() {
            return Due::Never;
        }
        let since = *self
            .inner
            .over_since
            .lock()
            .expect("over since")
            .entry(session.to_owned())
            .or_insert_with(Instant::now);
        match OVER.checked_sub(since.elapsed()).filter(|rest| !rest.is_zero()) {
            Some(rest) => in_a_while(rest),
            None => Due::Now,
        }
    }

    /// What someone's session left running changed: those with a finish still to tell are looked
    /// at in a moment, once for the changes that come together.
    pub(super) fn left_running_changed(&self) {
        if self.inner.changing.swap(true, Ordering::Relaxed) {
            return;
        }
        let watcher = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(CHANGED).await;
            watcher.inner.changing.store(false, Ordering::Relaxed);
            let Some(engine) = watcher.work().list.engine().bot_engine() else {
                return;
            };
            for id in watcher.kept().all_open().await {
                if Running::left_by(&engine, &id).await.is_none() {
                    watcher.look_at_open(&id, Duration::ZERO);
                }
            }
            for (id, waited) in watcher.kept().all_waited().await {
                if waited.from == ENGINE && Running::left_by(&engine, &id).await.is_none() {
                    let _ = watcher.settle(&id).await;
                }
            }
        });
    }

    /// The open request of `session` looked at `after` a while, unless a look is set for sooner.
    pub(super) fn look_at_open(&self, session: &str, after: Duration) {
        let at = Instant::now() + after;
        {
            let mut watching = self.inner.watching.lock().expect("watching");
            if self.inner.over() || watching.get(session).is_some_and(|set| *set <= at) {
                return;
            }
            watching.insert(session.to_owned(), at);
        }
        let (watcher, session) = (self.clone(), session.to_owned());
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep_until(at) => {}
                _ = watcher.inner.stopped.cancelled() => return,
            }
            {
                let mut watching = watcher.inner.watching.lock().expect("watching");
                // (One set for sooner since looks in its place.)
                if watching.get(&session) != Some(&at) {
                    return;
                }
                watching.remove(&session);
            }
            watcher.look_now(&session).await;
        });
    }

    async fn look_now(&self, id: &str) {
        if self.inner.over() || self.kept().session_told(id).await.open.is_none() {
            return;
        }
        let Some(engine) = self.work().list.engine().bot_engine() else {
            return self.look_at_open(id, AGAIN);
        };
        // (Gone, moved away, or no longer followed: nothing to wait for.)
        let Ok(session) = Self::session(&engine, id).await else {
            return self.look_at_open(id, UNREAD);
        };
        let followed = session
            .as_ref()
            .filter(|session| wakes_of(session).contains(&"finished"))
            .and_then(|session| Some((session, started_by(session)?)));
        let Some((session, starter)) = followed else {
            return self.kept().close(id).await;
        };
        // (Its turn's end comes back here.)
        if Self::at_work(&engine, id).await {
            return;
        }
        let Some(last) = turns::last_reply(&engine, id).await else {
            return self.look_at_open(id, AGAIN);
        };
        // (One whose last turn failed, or was cut short, finishes once it goes on.)
        let end = turns::last_turn_end(&last.whole).unwrap_or_default();
        let outcome = turns::work_outcome(&last.whole, &end["outcome"]);
        if outcome != "failed" && outcome != "interrupted" {
            self.finish(&engine, session, starter, Some(last)).await;
        }
    }
}
