//! What happened while the box was down (or while the engine couldn't be heard): each followed
//! session that finished, failed or asked since the box last heard of any, and hasn't been told,
//! told as it starts. Only once it could look at them all: until then, looked at again a minute on,
//! from the same time. A session it couldn't read doesn't hold back the others: they're told, and
//! it's looked at again (a few times, on a few starts). And answers given after their tool stopped
//! waiting, told to their conversations as the box starts and every few minutes.

use std::time::Duration;

use kuvo_engine::BotEngine;
use kuvo_peers::calls::known_home;
use tokio::sync::mpsc;
use serde_json::{Value, json};

use super::{
    Watcher,
    due::AFTER_START,
    held::{AGAIN, FIRST_LOOK},
    is_archived, started_by,
    told::{ENGINE, Note, heard_of, now},
    turns,
    wakes_of,
};

// How many times a catch-up that couldn't read some of the sessions is tried again, before they're
// let go of until the box starts the next time; and on how many starts in a row, before for good.
const TRIES: u32 = 10;
const UNREAD_STARTS: u64 = 3;
// How often answers given late that couldn't be told yet are tried again.
const LATE_AGAIN: Duration = Duration::from_secs(300);

/// COMPAT(2027-03-11): How much earlier than when it last heard every event a look back by time starts: a session is
/// written before its event reaches the feed, and the feed can run late under the very load that
/// makes a listener miss events, so a session written just before that time may be among those
/// missed. Only while `told.json` keeps no place in the turns' order (`kuvo_agents::sequence`):
/// on a box upgraded from one that kept none, or after an older release ran, or while a look holds
/// a session whose end isn't among those noted; or where this computer's list of turns' ends no
/// longer reaches back to it, or isn't kept at all. Every look back after the first that keeps it
/// goes by the order, exactly. (It can go only once all of those can: no released box lacks the
/// order, a held session always has a number, and every box keeps the order.)
/// Goes when all supported peers, clients and rollback releases use the replacement.
const LOOK_BACK_MARGIN: u64 = 10_000;

/// What's been told, to look back from once events went unheard: from `heard` at the latest (the
/// last turn's end heard in order; or, before `told.json` keeps one, when every event was heard
/// less `LOOK_BACK_MARGIN`). What's told can be later, moved on by what's still being told of
/// events heard before the gap, and a session that finished in the gap would be skipped.
pub(super) fn from_heard(told: Option<Value>, heard: kuvo_engine::HeardUntil) -> Option<Value> {
    told.map(|mut told| {
        if let Some(was) = heard_of(&told) {
            told["heard"] = json!(was.min(heard.sequence));
        } else {
            let since = told["since"].as_u64().unwrap_or(0);
            told["since"] = json!(since.min(heard.at.saturating_sub(LOOK_BACK_MARGIN)));
        }
        told
    })
}

/// Whether a followed session changed after what `before` was told of: ended a turn later in the
/// turns' order than the last end heard, as this computer noted it (`ends`), or was written after
/// its time; before `told.json` kept the order, written after its time; and, where the ends noted
/// don't reach back to the last heard, written after its time less `LOOK_BACK_MARGIN`. (A number
/// a conversation's header carries, from another computer it was moved or forked from, means
/// nothing here: only the ends this computer noted count.)
fn changed_after(before: &Value, data: &Value, ends: Option<&kuvo_engine::TurnEnds>) -> bool {
    let since = before["since"].as_u64().unwrap_or(0);
    let Some(heard) = heard_of(before) else {
        return updated(data) > since;
    };
    match ends.filter(|ends| ends.reaches(heard)) {
        Some(ends) => {
            let id = data["id"].as_str().unwrap_or_default();
            updated(data) > since || ends.last(id).is_some_and(|sequence| sequence > heard)
        }
        None => updated(data) > since.saturating_sub(LOOK_BACK_MARGIN),
    }
}

/// Until where in the turns' order a look has heard of everything: what it looked back from
/// (`before`) and those ended by `looked_at` (none: the order isn't kept here), short of those
/// `held` (each where its last turn ended, as noted here). One held whose end isn't among those
/// noted keeps the look back by time, which finds it.
fn heard_after(before: Option<u64>, looked_at: Option<u64>, held: &[Option<u64>]) -> Option<u64> {
    let looked = looked_at?.max(before.unwrap_or(0));
    held.iter()
        .map(|ended| ended.map(|sequence| sequence.saturating_sub(1)))
        .try_fold(looked, |heard, held| Some(heard.min(held?)))
}

fn updated(data: &Value) -> u64 {
    data["time"]["updated"].as_f64().map_or(0, |at| at as u64)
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
            for (id, waited) in self.kept().all_waited().await {
                if waited.from == ENGINE {
                    self.look_while_waiting(&id, FIRST_LOOK);
                }
            }
            // (What a request told of left running may have ended meanwhile.)
            for id in self.kept().all_open().await {
                self.look_at_open(&id, AFTER_START);
            }
            self.held_changed();
            if caught || self.inner.over() {
                self.forget_deleted().await;
                break;
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    /// What was told of sessions deleted since is kept no longer. (One that went to another computer
    /// may come back.)
    async fn forget_deleted(&self) {
        let Some(engine) = self.work().list.engine().bot_engine() else {
            return;
        };
        let told = self.kept().told().await.unwrap_or_default();
        let run = self.work().home.join("run");
        let mut deleted = Vec::new();
        for (id, _) in told["sessions"].as_object().into_iter().flatten() {
            if matches!(engine.session_here(id).await, Ok(None)) && known_home(&run, id).is_none() {
                deleted.push(id.clone());
            }
        }
        self.kept().forget_sessions(deleted).await;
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
        let gaps = self.kept().hearing.lock().expect("hearing").gaps();
        // (What changes from here on is looked at the next time, if it isn't heard of as it happens:
        // every turn's end said by now was noted before it was said, so it's among `ends`.)
        let looked = now();
        let events = self.work().list.engine().agent_events();
        let looked_at = events.as_ref().map(|events| events.heard_until().sequence);
        let ends = events.as_ref().and_then(kuvo_engine::AgentEvents::turn_ends);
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
        let followed: Vec<&Value> = listed
            .iter()
            .filter(|data| started_by(data).is_some() && !wakes_of(data).is_empty())
            .filter(|data| {
                changed_after(before, data, ends.as_ref())
                    || was_held.iter().any(|id| data["id"] == id.as_str())
            })
            .collect();
        // One waited for that isn't listed now (deleted, moved, put away): looked at, and let go of.
        for id in ours("waiting") {
            if !listed.iter().any(|data| data["id"] == id.as_str()) {
                let _ = self.settle(&id).await;
            }
        }
        let told = self.kept().told().await.unwrap_or_default();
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
            .await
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
        // (Caught up, unless more went unheard since this look started: the next look says.)
        if held.is_empty() && self.kept().hearing.lock().expect("hearing").looked(gaps) {
            self.inner.caught();
        }
        let until = held
            .iter()
            .map(|data| updated(data).saturating_sub(1))
            .fold(looked, u64::min);
        let ended = |data: &&Value| {
            let id = data["id"].as_str().unwrap_or_default();
            ends.as_ref().and_then(|ends| ends.last(id))
        };
        let heard = heard_after(heard_of(before), looked_at, &held.iter().map(ended).collect::<Vec<_>>());
        let holding = self.inner.holding.lock().expect("holding").clone();
        let followed_ids: Vec<String> = followed
            .iter()
            .map(|data| data["id"].as_str().unwrap_or_default().to_owned())
            .collect();
        let held_counts: Vec<(String, u64)> = held
            .iter()
            .map(|data| {
                (
                    data["id"].as_str().unwrap_or_default().to_owned(),
                    count(data) + 1,
                )
            })
            .collect();
        let working = working.to_vec();
        self.kept().change_told(
            move |told| {
                let mut counts = told["unread"].as_object().cloned().unwrap_or_default();
                for id in &followed_ids {
                    counts.shift_remove(id);
                }
                for (id, count) in &held_counts {
                    counts.insert(id.clone(), json!(count));
                }
                let told = told.as_object_mut().expect("told");
                if counts.is_empty() {
                    told.shift_remove("unread");
                } else {
                    told.insert("unread".into(), json!(counts));
                }
                match heard {
                    Some(heard) => told.insert("heard".into(), json!(heard)),
                    None => told.shift_remove("heard"),
                };
                // Held here as the box stopped, and looked at now: told, nothing to tell, or held again.
                if let Some(kept) = told.get_mut("held").and_then(Value::as_object_mut) {
                    for id in &was_held {
                        let again = holding.contains(id)
                            || working.contains(id)
                            || held_counts.iter().any(|(held_id, _)| held_id == id);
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
        ).await;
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
                self.tell_asks_once(id, starter, asks).await;
            } else {
                self.kept().suppress_ask_news(id, asks.into_iter().filter_map(|(ask, _)| ask)).await;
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
        let was = self.kept().session_told(id).await;
        let last = turns::last_reply(engine, id).await.ok_or(())?;
        // Its finish was waiting as the box stopped: looked at as it would have been.
        if self
            .kept()
            .waited(id)
            .await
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
            self.note_told(id, noted(reply, None)).await;
            return Ok(());
        }
        // Stopped (by you, or cut short): nothing to tell, as while the box runs.
        if outcome == "interrupted" {
            self.note_told(id, noted(reply, None)).await;
            return Ok(());
        }
        if !failed {
            self.finish(engine, data, starter, Some(last)).await;
            return Ok(());
        }
        let end = turns::last_turn_end(&last.whole).unwrap_or_default();
        self.failed(engine, data, starter, &end["error"], Some(&last)).await;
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

    use kuvo_engine::{HeardUntil, TurnEnds};

    fn session(id: &str, updated: u64) -> Value {
        json!({ "id": id, "time": { "updated": updated } })
    }

    /// The ends this computer noted, every one from `reach` on.
    fn ends(reach: u64, last: &[(&str, u64)]) -> TurnEnds {
        TurnEnds { reach, last: last.iter().map(|(id, at)| ((*id).to_owned(), *at)).collect() }
    }

    // Told until later than the events last heard in order (a finish heard before the gap told
    // after it): the look back starts where the events went unheard, so a session that finished
    // in the gap is looked at. By the turns' order once it's kept; by time, less a margin, before.
    #[test]
    fn a_look_back_after_a_gap_starts_where_the_events_went_unheard() {
        let heard = HeardUntil { sequence: 40, at: 50_000 };
        let by_time = json!({ "since": 90_000, "sessions": {} });
        let looked = from_heard(Some(by_time.clone()), heard).unwrap();
        assert_eq!(looked["since"], 50_000 - LOOK_BACK_MARGIN);
        assert!(looked["heard"].is_null(), "{looked}");
        let later = HeardUntil { sequence: 40, at: 200_000 };
        assert_eq!(from_heard(Some(by_time), later).unwrap()["since"], 90_000);
        let in_order = json!({ "since": 90_000, "heard": 60, "heardSince": 90_000, "sessions": {} });
        let looked = from_heard(Some(in_order.clone()), heard).unwrap();
        assert_eq!((&looked["heard"], &looked["since"]), (&json!(40), &json!(90_000)), "no margin");
        assert_eq!(from_heard(Some(in_order), HeardUntil { sequence: 70, ..heard }).unwrap()["heard"], 60);
        assert_eq!(from_heard(None, heard), None);
    }

    // A session written before an earlier session's end was said: its end said after, missed, and
    // the earlier one heard. By time it's older than when every event was heard, even past the
    // margin; in the turns' order it's later, and the look back finds it. The end that was heard
    // isn't looked at again.
    #[test]
    fn a_session_written_before_an_earlier_end_was_said_is_found_by_the_look_back() {
        let told = json!({ "since": 100_000, "heard": 7, "heardSince": 100_000, "sessions": {} });
        let heard = HeardUntil { sequence: 7, at: 100_000 };
        let before = from_heard(Some(told), heard).unwrap();
        let noted = ends(1, &[("ses_early", 8), ("ses_heard", 7)]);
        let written_early = session("ses_early", 100_000 - 2 * LOOK_BACK_MARGIN);
        assert!(changed_after(&before, &written_early, Some(&noted)));
        let by_time = from_heard(Some(json!({ "since": 100_000, "sessions": {} })), heard).unwrap();
        assert!(!changed_after(&by_time, &written_early, Some(&noted)), "the margin alone misses it");
        assert!(!changed_after(&before, &session("ses_heard", 99_000), Some(&noted)), "heard already");
        assert!(!changed_after(&before, &session("ses_none", 99_000), Some(&noted)), "ended no turn since");
        assert!(changed_after(&before, &session("ses_none", 100_500), Some(&noted)), "written since");
    }

    // A turn's end is noted in this computer's own list before it's said, whatever its
    // conversation's header is doing (busy, or failing to be written): a look back finds it there,
    // though the conversation wasn't written after what was told (#5596).
    #[test]
    fn an_end_whose_conversation_couldnt_be_written_is_found_by_the_look_back() {
        let before = json!({ "since": 100_000, "heard": 7, "heardSince": 100_000, "sessions": {} });
        let unwritten = session("ses_unwritten", 10);
        assert!(changed_after(&before, &unwritten, Some(&ends(1, &[("ses_unwritten", 9)]))));
        assert!(!changed_after(&before, &unwritten, Some(&ends(1, &[]))));
        // (Held, it holds where the look got to before its end.)
        assert_eq!(heard_after(Some(7), Some(12), &[Some(9)]), Some(8));
    }

    // A conversation moved or forked here keeps whatever its header carried from the computer it
    // came from (`time.sequence`, as a development build wrote it): a number from another computer's order.
    // It counts for nothing here, high or low: neither looked at again for it, nor passed by for
    // it once it ends a turn here (#5596).
    #[test]
    fn a_number_from_another_computer_makes_no_end_skipped_or_repeated() {
        let before = json!({ "since": 100_000, "heard": 40, "heardSince": 100_000, "sessions": {} });
        let mut moved = session("ses_moved", 10);
        moved["time"]["sequence"] = json!(u64::MAX / 2);
        assert!(!changed_after(&before, &moved, Some(&ends(1, &[]))), "not looked at again");
        assert!(!changed_after(&before, &moved, Some(&ends(1, &[("ses_moved", 30)]))), "heard here");
        let mut forked = session("ses_forked", 10);
        forked["time"]["sequence"] = json!(3);
        assert!(changed_after(&before, &forked, Some(&ends(1, &[("ses_forked", 41)]))), "ended here since");
        assert_eq!(heard_after(Some(40), Some(50), &[None]), None, "held by time, not its header");
    }

    // COMPAT(2027-03-11): Upgraded from a box that kept no turns' order: the first look back goes by time (with the
    // margin after a gap); the look then keeps where it got to in the order, and every look back
    // after goes by that, unless one it holds ended no turn noted here, an older release ran
    // meanwhile and moved its time on without it, or the ends noted here no longer reach back to
    // it (the list lost, or far more ends since than it keeps).
    // Goes when all supported peers, clients and rollback releases use the replacement.
    #[test]
    fn an_upgraded_box_looks_back_by_time_once() {
        let noted = ends(1, &[("ses_a", 21)]);
        let upgraded = json!({ "since": 50_000, "sessions": {} });
        assert!(changed_after(&upgraded, &session("ses_b", 60_000), Some(&noted)), "by time");
        assert!(!changed_after(&upgraded, &session("ses_a", 40_000), Some(&noted)), "by time, its end unread");
        assert_eq!(heard_after(None, Some(20), &[]), Some(20));
        assert_eq!(heard_after(None, Some(20), &[Some(12)]), Some(11));
        assert_eq!(heard_after(None, Some(20), &[Some(12), None]), None, "by time once more");
        assert_eq!(heard_after(None, None, &[]), None, "no order kept here");
        let after = json!({ "since": 50_000, "heard": 20, "heardSince": 50_000, "sessions": {} });
        assert!(!changed_after(&after, &session("ses_b", 40_000), Some(&noted)), "by the order");
        assert!(changed_after(&after, &session("ses_a", 40_000), Some(&noted)));
        let older_ran = json!({ "since": 70_000, "heard": 20, "heardSince": 50_000, "sessions": {} });
        assert!(!changed_after(&older_ran, &session("ses_a", 40_000), Some(&noted)), "by time again");
        assert!(changed_after(&older_ran, &session("ses_b", 70_500), Some(&noted)));
        let short = ends(30, &[("ses_a", 31)]);
        assert!(!changed_after(&after, &session("ses_a", 30_000), Some(&short)), "by time");
        assert!(changed_after(&after, &session("ses_a", 45_000), Some(&short)), "with the margin");
        assert!(changed_after(&after, &session("ses_a", 45_000), None), "none kept here");
    }

    // Started again, a look back never goes back before where the last one got to, though nothing
    // has been said since the start: so it never reads again what was looked at, past the few
    // hundred sessions whose telling is kept.
    #[test]
    fn a_look_after_a_restart_keeps_where_the_last_one_got_to() {
        assert_eq!(heard_after(Some(5_000), Some(0), &[]), Some(5_000));
        assert_eq!(heard_after(Some(5_000), Some(6_000), &[]), Some(6_000));
        assert_eq!(heard_after(Some(5_000), Some(6_000), &[Some(4_000)]), Some(3_999));
    }
}
