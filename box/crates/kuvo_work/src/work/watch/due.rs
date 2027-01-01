//! When a request's starter is told of it: at the first end with nothing it started still running, or
//! nothing but a server left up. While a command or subagent of its own runs, that ending has it go
//! on by itself, so nobody is told but once it takes unusually long. A request told of while
//! something ran is open (`told::Open`): told once more, with all it said since, at its end, and
//! looked at again as what it left running changes, once it's been quiet for a while, and as the
//! box starts.

use std::{sync::atomic::Ordering, time::Duration};

use kuvo_engine::BotEngine;
use tokio::time::Instant;

use super::{
    Watcher,
    background::Running,
    held::AGAIN,
    started_by,
    told::{ENGINE, Open, now},
    turns::{self, Began, BeganBy, Request},
    wakes_of,
};

/// How long a session is quiet, with something still running, before what it said is sent without
/// waiting for the end (ms).
pub const QUIET: u64 = 30 * 60_000;
/// How long after what it left running ended a session may still go on by itself: longer than any
/// coding agent takes to begin that turn (Claude Code: 5 s, then as its process next listens).
pub const OVER: Duration = Duration::from_secs(12);
/// How long after the box started what a session left running may still be on its way to being
/// listed, as its agent's process is taken up again.
pub const AFTER_START: Duration = Duration::from_secs(15);
/// How soon a session that couldn't be read is looked at again.
pub(super) const UNREAD: Duration = Duration::from_secs(10);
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
/// was; `running`: what it left running; `began`: what began its latest turn. (What ran before its
/// starter wrote doesn't keep the answer to that waiting.)
fn due(request: &Request, open: Option<&Open>, running: Option<&Running>, began: Option<&Began>, now: u64) -> Due {
    let Some(running) = running else {
        return Due::Now;
    };
    let first = open.is_none_or(|open| open.request != request.id || open.at.is_none());
    let told = first && began.is_none_or(|began| began.kind != BeganBy::You);
    if told && !running.goes_on(request.asked_last.unwrap_or(0)) {
        return Due::Now;
    }
    // Don't send a successful finish at the quiet deadline if the request
    // is still waiting for a command. Keep the old rule for helpers and
    // requests a previous version already reported.
    if first && running.waits_for_command(request.asked_last.unwrap_or(0)) {
        return Due::At(running.until());
    }
    if !told && request.report().is_none() {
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
        began: Option<&Began>,
        waited: bool,
    ) -> Due {
        let at = now();
        let end = request.last_end.as_ref().map(|end| end.at);
        if running.is_some() {
            self.inner.over_since.lock().expect("over since").remove(session);
            let due = due(request, open, running, began, at);
            if matches!(due, Due::At(_)) {
                self.inner.held_at.lock().expect("held at").insert(session.to_owned(), end);
            }
            return due;
        }
        let in_a_while = |rest: Duration| Due::At(at.saturating_add(rest.as_millis() as u64));
        let reported = open.is_some_and(|open| open.at.is_some());
        // (Held while something ran, and no turn of it ended since: that ending may have it go on.)
        let held = self.inner.held_at.lock().expect("held at").get(session).copied();
        let going_on = held.is_some_and(|held| held == end);
        if (reported || waited && held.is_none())
            && let Some(rest) = AFTER_START.checked_sub(self.inner.started.elapsed())
        {
            return in_a_while(rest);
        }
        // (No turn of it ended since its last report.)
        if !going_on && (!reported || request.last_end.is_some()) {
            return Due::Now;
        }
        // (It runs still, past how long it counts: a server left up isn't news as it's let go of.)
        if reported && engine.left_running(session).await.is_some()
            && !going_on
        {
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
                    watcher.settle_in(&id, Duration::ZERO);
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
        if self.inner.over() {
            return;
        }
        let Some(open) = self.kept().session_told(id).await.open else {
            return;
        };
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
        // (Told of as it failed, it's still to be done, whoever tries it again.)
        let goes_on = if open.until.is_none() { last.may_go_on() } else { Self::to_go_on(&engine, id, &last).await };
        if !goes_on {
            self.finish(&engine, session, starter, Some(last)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::work::watch::{told::End, turns::TurnSaid};

    #[test]
    fn a_finish_waits_for_its_command_but_never_for_a_service() {
        let request = Request {
            id: "msg_1".into(),
            at: Some(10),
            asked_last: Some(10),
            order: None,
            ended: true,
            turns: vec![TurnSaid { left: false, said: Some("The build runs.".into()) }],
            reopened: None,
            earlier: None,
            last_end: Some(End { id: "idl_1".into(), at: 100 }),
            by_itself: false,
            from: None,
        };
        let left = |started: u64, ports: &[u16]| -> Running {
            serde_json::from_value(json!({ "commands": [{ "id": "c", "command": "make", "started": started, "ports": ports }] })).unwrap()
        };
        let build = left(50, &[]);
        assert_eq!(due(&request, None, None, None, 101), Due::Now);
        for now in [101, 100 + QUIET] {
            assert_eq!(due(&request, None, Some(&build), None, now), Due::At(build.until()));
        }
        let mut server = left(50, &[]);
        server.commands[0].command = "npm run dev".into();
        assert_eq!(due(&request, None, Some(&server), None, 101), Due::Now);
        assert_eq!(due(&request, None, Some(&left(50, &[5173])), None, 101), Due::Now, "a server never ends by itself");
        assert_eq!(due(&request, None, Some(&left(5, &[])), None, 101), Due::Now, "it ran before this was asked");
    }
}
