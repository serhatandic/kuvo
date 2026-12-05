//! What happened while the box was down (or while the engine couldn't be heard): each followed
//! session that finished, failed or asked since the box last heard of any, and hasn't been told,
//! told as it starts. Only once it could look at them all: until then, looked at again a minute on,
//! from the same time. A session it couldn't read doesn't hold back the others: they're told, and
//! it's looked at again (a few times, on a few starts). And answers given after their tool stopped
//! waiting, told to their conversations as the box starts and every few minutes.

use std::time::Duration;

use kuvo_engine::BotEngine;
use tokio::sync::mpsc;
use serde_json::{Value, json};

use super::{
    Watcher,
    held::{AGAIN, FIRST_LOOK},
    is_archived, started_by,
    told::{ENGINE, Note, now},
    turns::{self, BeganBy},
    wakes_of,
};

// How many times a catch-up that couldn't read some of the sessions is tried again, before they're
// let go of until the box starts the next time; and on how many starts in a row, before for good.
const TRIES: u32 = 10;
const UNREAD_STARTS: u64 = 3;
// How often answers given late that couldn't be told yet are tried again.
const LATE_AGAIN: Duration = Duration::from_secs(300);

/// How much earlier than when it last heard every event a look back starts: a session is written
/// before its event reaches the feed, and the feed can run late under the very load that makes a
/// listener miss events, so a session written just before that time may be among those missed.
/// (Stopgap → #5287: one sequence for events and writes makes the look back exact.)
const LOOK_BACK_MARGIN: u64 = 10_000;

/// What's been told, to look back from once events went unheard: from `heard` (until when every
/// event was heard, less `LOOK_BACK_MARGIN`) at the latest. Its own time can be later, moved on by
/// what's still being told of events heard before the gap, and a session that finished in the gap
/// would be skipped.
pub(super) fn from_heard(told: Option<Value>, heard: u64) -> Option<Value> {
    told.map(|mut told| {
        let since = told["since"].as_u64().unwrap_or(0);
        told["since"] = json!(since.min(heard.saturating_sub(LOOK_BACK_MARGIN)));
        told
    })
}

impl Watcher {
    /// As the box starts: what happened while it was down, and late answers, told; tried again as
    /// it couldn't be. What it gives looks again, from what was told by then, at what happened
    /// while the engine's events went unheard (the watcher fell behind): one look at a time, and
    /// one asked for while another goes waits for it.
    pub(super) fn catch_up(&self, before: Option<Value>) -> mpsc::Sender<Option<Value>> {
        let (again, mut asked) = mpsc::channel::<Option<Value>>(1);
        let watcher = self.clone();
        tokio::spawn(async move {
            watcher.look_back(before).await;
            while let Some(before) = asked.recv().await {
                watcher.look_back(before).await;
            }
        });
        let late = self.clone();
        tokio::spawn(async move {
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let run = late.work().home.join("run");
            files.set_targets(vec![run.join("work/asks.json")], vec![(run.join("moves"), false)]);
            let mut states = late.work().list.engine().states();
            loop {
                if late.inner.over() { return; }
                let pending = late.tell_late_answers().await;
                tokio::select! {
                    _ = late.inner.stopped.cancelled() => return,
                    _ = files.changed() => {},
                    changed = states.changed() => if changed.is_err() { return; },
                    _ = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::WorkLateAnswer, LATE_AGAIN), if pending => {},
                }
            }
        });
        again
    }

    /// What happened since `before`, told; looked at again a while on until it all could be.
    async fn look_back(&self, before: Option<Value>) {
        let mut tries = 0;
        loop {
            let caught = self.catch_up_once(before.as_ref(), &mut tries).await;
            for (id, waited) in self.kept().all_waited() {
                if waited.from == ENGINE {
                    self.look_while_waiting(&id, FIRST_LOOK);
                }
            }
            if caught || self.inner.over() {
                break;
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    /// Answered after their tool stopped waiting, and not told yet: told now.
    async fn tell_late_answers(&self) -> bool {
        let untold = |each: &Value| each["answered"].is_object() && each["late"] == true && each["toldLate"] != true;
        let asks = self.work().kept_asks();
        for ask in asks.iter().filter(|each| untold(each)).filter_map(|ask| ask["id"].as_str()) {
            self.work().tell_late(ask).await;
        }
        self.work().kept_asks().iter().any(untold)
    }

    /// One look; whether it's done (nothing left to look at again).
    async fn catch_up_once(&self, before: Option<&Value>, tries: &mut u32) -> bool {
        let Some(before) = before else {
            self.inner.caught();
            return true;
        };
        let Some(engine) = self.work().list.engine().bot_engine() else {
            return false;
        };
        let since = before["since"].as_u64().unwrap_or(0);
        // (What changes from here on is looked at the next time, if it isn't heard of as it happens.)
        let looked = now();
        let Some(listed) = work_sessions(&engine).await else {
            return false;
        };
        let working: Vec<String> = engine.running_ids().await.into_iter().collect();
        let ours = |key: &str| -> Vec<String> {
            let each = before[key].as_object().into_iter().flatten();
            each.filter(|(_, each)| each["from"] == ENGINE)
                .map(|(id, _)| id.clone())
                .collect()
        };
        let was_held = [ours("held"), ours("waiting")].concat();
        let updated = |data: &Value| data["time"]["updated"].as_f64().map_or(0, |at| at as u64);
        let followed: Vec<&Value> = listed
            .iter()
            .filter(|data| started_by(data).is_some() && !wakes_of(data).is_empty())
            .filter(|data| {
                updated(data) > since || was_held.iter().any(|id| data["id"] == id.as_str())
            })
            .collect();
        // One waited for that isn't listed now (deleted, moved, put away): looked at, and let go of.
        for id in ours("waiting") {
            if !listed.iter().any(|data| data["id"] == id.as_str()) {
                let _ = self.settle(&id).await;
            }
        }
        let told = self.kept().told().unwrap_or_default();
        let mut unread = Vec::new();
        for data in &followed {
            if self
                .tell_what_happened(&engine, data, &working, &told)
                .await
                .is_err()
            {
                unread.push(*data);
            }
        }
        // What the others ask now is theirs to say, however long since they last changed: a
        // question can come before anything of its turn is written. (One whose asks can't be read
        // asks nothing that's here to answer.)
        for data in listed.iter().filter(|data| {
            started_by(data).is_some() && !followed.iter().any(|each| each["id"] == data["id"])
        }) {
            self.tell_asks(&engine, data, &told).await;
        }
        if !unread.is_empty() {
            *tries += 1;
            if *tries < TRIES {
                return false;
            }
        }
        // Let go of for now: from just before them, looked at again as the box starts the next time;
        // one it couldn't read on a few starts in a row, for good.
        let starts = self
            .kept()
            .told()
            .map(|told| told["unread"].clone())
            .unwrap_or_default();
        let count = |data: &Value| {
            starts[data["id"].as_str().unwrap_or_default()]
                .as_u64()
                .unwrap_or(0)
        };
        let held: Vec<&Value> = unread
            .into_iter()
            .filter(|data| count(data) + 1 < UNREAD_STARTS)
            .collect();
        if held.is_empty() {
            self.inner.caught();
        }
        let until = held
            .iter()
            .map(|data| updated(data).saturating_sub(1))
            .fold(looked, u64::min);
        let holding = self.inner.holding.lock().expect("holding").clone();
        self.kept().change_told(
            |told| {
                let mut counts = told["unread"].as_object().cloned().unwrap_or_default();
                for data in &followed {
                    counts.shift_remove(data["id"].as_str().unwrap_or_default());
                }
                for data in &held {
                    counts.insert(
                        data["id"].as_str().unwrap_or_default().to_owned(),
                        json!(count(data) + 1),
                    );
                }
                let told = told.as_object_mut().expect("told");
                if counts.is_empty() {
                    told.shift_remove("unread");
                } else {
                    told.insert("unread".into(), json!(counts));
                }
                // Held here as the box stopped, and looked at now: told, nothing to tell, or held again.
                if let Some(kept) = told.get_mut("held").and_then(Value::as_object_mut) {
                    for id in &was_held {
                        let again = holding.contains(id)
                            || working.contains(id)
                            || held.iter().any(|data| data["id"] == id.as_str());
                        if !again {
                            kept.shift_remove(id);
                        }
                    }
                    if kept.is_empty() {
                        told.shift_remove("held");
                    }
                }
            },
            Some(ENGINE),
            until,
        );
        held.is_empty()
    }

    /// What one followed session did that its starter hasn't been told; an error where it can't be
    /// read.
    async fn tell_what_happened(
        &self,
        engine: &BotEngine,
        data: &Value,
        working: &[String],
        told: &Value,
    ) -> Result<(), ()> {
        let whole = self.tell_asks(engine, data, told).await;
        self.tell_if_finished(engine, data, working).await?;
        // (Questions it couldn't read: it isn't past them, though it's told of the rest.)
        if whole { Ok(()) } else { Err(()) }
    }

    /// What a followed session asks now that its starter hasn't been told (as `told` has it, read
    /// once for the look), told; whether its questions could all be read.
    async fn tell_asks(&self, engine: &BotEngine, data: &Value, told: &Value) -> bool {
        let (id, starter) = (
            data["id"].as_str().unwrap_or_default(),
            started_by(data).unwrap_or_default(),
        );
        if !wakes_of(data).contains(&"asks") {
            return true;
        }
        let (permissions, questions, whole) = asks_in(engine, id).await;
        let was: super::told::SessionTold =
            serde_json::from_value(told["sessions"][id].clone()).unwrap_or_default();
        let asks: Vec<(Option<String>, String)> = permissions
            .iter()
            .map(|each| (each, self.work().permission_line(data, each)))
            .chain(questions.iter().map(|each| (each, self.work().form_line(data, each))))
            .map(|(each, line)| (each["id"].as_str().map(str::to_owned), line))
            .filter(|(ask, _)| !was.told_ask(ask.as_deref()))
            .collect();
        // (One stopped tells only what didn't go with its stop, as while the box runs.)
        if !asks.is_empty() {
            if self.asks_anew(engine, id).await {
                self.tell_asks_once(id, starter, asks);
            } else {
                self.kept().suppress_ask_news(id, asks.into_iter().filter_map(|(ask, _)| ask));
            }
        }
        whole
    }

    async fn tell_if_finished(
        &self,
        engine: &BotEngine,
        data: &Value,
        working: &[String],
    ) -> Result<(), ()> {
        let (id, starter) = (
            data["id"].as_str().unwrap_or_default(),
            started_by(data).unwrap_or_default(),
        );
        if !wakes_of(data).contains(&"finished") || working.iter().any(|each| each == id) {
            return Ok(());
        }
        let was = self.kept().session_told(id);
        let last = turns::last_reply(engine, id).await.ok_or(())?;
        // Its finish was waiting as the box stopped: looked at as it would have been.
        if self
            .kept()
            .waited(id)
            .is_some_and(|waited| waited.from == ENGINE)
        {
            self.finish(engine, data, starter, Some(last)).await;
            return Ok(());
        }
        // (Its work's, past a summary after it, whose own run says how that went.)
        let outcome = turns::work_outcome(&last.whole, &data["outcome"]);
        let failed = outcome == "failed";
        let reply = last
            .id
            .clone()
            .filter(|reply| Some(reply) != was.reply.as_ref());
        // A turn that failed before it replied: told by its end, once.
        let before_told = was
            .at
            .is_some_and(|at| last.turn_at.unwrap_or(u64::MAX) <= at);
        let failed_bare = failed
            && reply.is_none()
            && last.turn.is_some()
            && last.turn != was.turn
            && !before_told;
        if reply.is_none() && !failed_bare {
            return Ok(());
        }
        let noted = |reply: Option<String>, turn: Option<String>| Note {
            reply,
            turn,
            ..Note::default()
        };
        // Told as it finished, its reply unread then: this one was there by then.
        let written = last
            .at
            .or(data["time"]["updated"].as_f64().map(|at| at as u64))
            .unwrap_or(u64::MAX);
        if reply.is_some() && was.at.is_some_and(|at| written <= at) {
            self.note_told(id, noted(reply, None));
            return Ok(());
        }
        // Stopped (by you, or cut short): nothing to tell, as while the box runs.
        if outcome == "interrupted" {
            self.note_told(id, noted(reply, None));
            return Ok(());
        }
        if !failed {
            self.finish(engine, data, starter, Some(last)).await;
            return Ok(());
        }
        if is_archived(data)
            || self.stays_stopped(id, Some(&last))
            || last.began.kind == BeganBy::You
        {
            self.note_told(id, noted(reply, last.turn.clone()));
            return Ok(());
        }
        let line = self.failed_line_of(engine, data, None).await;
        self.tell(starter, line, false);
        // (Its failure answers the request it worked on, as while the box runs.)
        let request = self.request_now(engine, id, starter, Some(&last)).await;
        let note = Note {
            at: Some(now()),
            request: request.map(|request| request.id),
            ..noted(reply, last.turn.clone())
        };
        self.note_told(id, note);
        Ok(())
    }
}

/// Every session here that's someone's work (started by another conversation), whole: none when a
/// page can't be read.
pub(super) async fn work_sessions(engine: &BotEngine) -> Option<Vec<Value>> {
    work_sessions_as(engine, false).await
}

/// As `work_sessions`, those put away too where `archived`.
pub(super) async fn work_sessions_as(engine: &BotEngine, archived: bool) -> Option<Vec<Value>> {
    let theirs = |data: &Value| {
        data["id"].is_string()
            && data["parentID"].is_null()
            && (archived || !is_archived(data))
            && started_by(data).is_some()
    };
    // (Only theirs copied: on a computer of thousands of conversations, a few are a bot's work.)
    let mut found: Vec<Value> = engine
        .agent_sessions_where(|header, _| {
            // (Started by another first: most conversations weren't, and are passed by at once.)
            header
                .get("metadata")
                .and_then(|metadata| metadata["kuvo"]["startedBy"].as_str())
                .is_some_and(|by| !by.is_empty())
                && header.get("id").is_some_and(Value::is_string)
                && header.get("parentID").is_none_or(Value::is_null)
        })
        .await
        .into_iter()
        .map(|(data, _)| data)
        .filter(theirs)
        .collect();
    let created = |data: &Value| data["time"]["created"].as_f64().unwrap_or(0.0);
    found.sort_by(|a, b| created(b).total_cmp(&created(a)));
    Some(found)
}

/// What a session (or one of its subagents) asks now: its permissions and questions, and whether
/// its questions could all be read. (A coding agent's subagents ask in its own conversation.)
pub(super) async fn asks_in(engine: &BotEngine, session: &str) -> (Vec<Value>, Vec<Value>, bool) {
    let Some((permissions, questions)) = engine.asks(session).await else {
        return (Vec::new(), Vec::new(), false);
    };
    let asked = |mut each: Value| {
        each["asker"] = Value::from(session);
        each
    };
    let permissions = permissions.into_iter().filter(|each| each["id"].is_string()).map(asked).collect();
    let questions = questions.into_iter().filter(|each| each["id"].is_string()).map(asked).collect();
    (permissions, questions, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Told until later than the events last heard in order (a finish heard before the gap told
    // after it): the look back starts where the events went unheard, so a session that finished
    // in the gap is looked at.
    #[test]
    fn a_look_back_after_a_gap_starts_where_the_events_went_unheard() {
        let told = json!({ "since": 90_000, "sessions": {} });
        let heard = 50_000;
        assert_eq!(from_heard(Some(told.clone()), heard).unwrap()["since"], heard - LOOK_BACK_MARGIN);
        assert_eq!(from_heard(Some(told), 200_000).unwrap()["since"], 90_000);
        assert_eq!(from_heard(None, heard), None);
    }
}
