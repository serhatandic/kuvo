//! Stopping someone's work for the user (Stop on its row, Stop All), rather than for its lead
//! (stop_session): what it left running and its wake-ups end with its turn, and its lead is told
//! once that the user stopped it, if it still waited on it, so it never waits on a session that
//! won't finish now (PROTOCOL.md, "Work › Background work › Stopping"). Nothing more comes from it
//! until it's written to again.

use std::{collections::HashSet, time::Duration};

use http::StatusCode;
use kuvo_engine::{BotEngine, StoppedBy, WorkStopped, WorkStops};
use kuvo_server::Refusal;
use kuvo_store::wakes;
use serde_json::Value;

use super::{
    catchup::{asks_in, work_sessions},
    is_archived, started_by,
    told::Kept,
    wakes_of, works_for,
};
use crate::{bots::here::BotHere, work::Work};


fn session_id(session: &str) -> bool {
    (1..=100).contains(&session.len())
        && session
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// The sessions at work now.
async fn working_now(engine: &BotEngine) -> HashSet<String> {
    engine.running_ids().await
}

/// Whether a session (or one of its subagents) asks something now.
async fn asking_now(engine: &BotEngine, session: &str) -> bool {
    let (permissions, questions, _) = asks_in(engine, session).await;
    !permissions.is_empty() || !questions.is_empty()
}

/// What a session does or would do by itself now, for Stop All to end.
pub(super) struct Going {
    /// It's in a turn, asks something or waits at a usage limit: its queue is stopped with it. (With
    /// only something it left running or a timer, its next message just goes.)
    pub holds: bool,
}

impl Going {
    /// How the person's Stop All stops it.
    pub(super) fn stopped_by(&self) -> StoppedBy {
        if self.holds { StoppedBy::User } else { StoppedBy::UserAtRest }
    }
}

impl Work {
    /// What `session` has going, by the sessions at work now (`at_work_now`); none at rest.
    pub(super) async fn going(&self, engine: &BotEngine, session: &str, (working, turns): (&HashSet<String>, &HashSet<String>)) -> Option<Going> {
        let holds = turns.contains(session) || engine.waits_at_limit(session).await || asking_now(engine, session).await;
        (holds || working.contains(session) || self.has_wake_ups(session)).then_some(Going { holds })
    }

    pub(super) fn kept(&self) -> Kept {
        Kept::new(&self.home.join("run"))
    }

    /// Whether a session may have wake-ups or watches of its own waiting: also where that can't be read.
    pub fn has_wake_ups(&self, session: &str) -> bool {
        let count = wakes::Database::of(&self.home).read(|tables| wakes::from_files::known_of(tables, session).and_then(|()| tables.count(session)));
        !count.is_ok_and(|count| count == (0, 0))
    }

    // The wake-ups and watches a session keeps of its own (not a bot's, whose are its bot's).
    fn end_wake_ups(&self, session: &str) {
        if !session_id(session) {
            return;
        }
        let database = wakes::Database::of(&self.home);
        let cancelled = database.write(|tables| {
            tables.cancel_all(session)?;
            wakes::from_files::let_be(tables, session)
        });
        if let Err(error) = cancelled {
            eprintln!("Kuvo could not cancel the wake-ups of {session}: {error}");
        }
        // (Those the version before finds, should it come back.)
        if wakes::from_files::tried(&self.home).unwrap_or(true) {
            for kind in ["wakes", "watches"] {
                let _ = std::fs::remove_dir_all(self.home.join("wakes").join(session).join(kind));
            }
        }
        // (Again: what was just removed there isn't a change of the version before.)
        if let Err(error) = database.write(|tables| wakes::from_files::let_be(tables, session)) {
            eprintln!("Kuvo could not cancel the older wake-ups of {session}: {error}");
        }
    }

    /// The sessions at work now: in a turn, or with something they left running.
    pub(crate) async fn at_work_now(
        &self,
        engine: &BotEngine,
    ) -> (HashSet<String>, HashSet<String>) {
        let turns = working_now(engine).await;
        let mut working = turns.clone();
        working.extend(kuvo_store::background::active_sessions(
            &self.home.join("run"),
            super::told::now(),
        ));
        (working, turns)
    }

    // What it left running, ended: its commands and its subagents.
    async fn end_background(&self, engine: &BotEngine, session: &str) {
        // (A coding agents' conversation: through its agent, and again once its turn ended, as
        // its agent tells what that left running only then; never into a turn since.)
        if engine.stop_agent_background(session).await.is_none() {
            return;
        }
        let (engine, session) = (self.list.engine().work_engine(), session.to_owned());
        tokio::spawn(async move {
            engine
                .stop_left_running(&session, Duration::from_secs(20), Duration::from_millis(4200))
                .await;
        });
    }

    /// Stop for a session someone started, `by` the person or its lead: its turn, what it left
    /// running, and its wake-ups and watches. Noted first: the end of a command stopped here isn't news.
    /// Its state, and what it said that its starter hasn't been told.
    pub async fn stop_work(
        &self,
        engine: &BotEngine,
        session: &str,
        by: StoppedBy,
        items: Vec<String>,
        turn: Option<String>,
    ) -> Result<(Value, Option<String>), Refusal> {
        let kept = self.kept();
        let (before, waited) = (kept.stopped().await.contains_key(session), kept.waited(session).await);
        kept.note_stopped(session).await;
        self.end_wake_ups(session);
        self.background_commands.stop_session(session);
        let state = match self.list.engine().stop_work(session, by, items, turn).await {
            Ok(state) => state,
            // (It goes on, and is told of as before.)
            Err(refusal) => {
                if !before {
                    kept.forget_stopped(session).await;
                }
                if let Some(waited) = waited {
                    kept.wait(session, &waited).await;
                }
                return Err(refusal);
            }
        };
        let said = self.answer_request(engine, session).await;
        self.end_background(engine, session).await;
        Ok((state, said))
    }

    /// What `session` does that its starter is still to hear of, up to its newest message where
    /// it's in a turn.
    async fn to_tell(&self, engine: &BotEngine, session: &str) -> Option<super::turns::Request> {
        let data = engine.session_data(session).await.ok()?;
        let starter = started_by(&data)?;
        let last = super::turns::last_reply(engine, session).await?;
        let was = self.kept().session_told(session).await;
        let held = self.kept().waited(session).await.is_some();
        let mut request = super::turns::request_of(engine, session, starter, &last, &was, held).await.ok()??;
        request.last_end = last.so_far().or(request.last_end);
        Some(request)
    }

    /// The request of its starter's that `session` works on, answered by its stop: what it does
    /// after it's set going again by anyone but its starter isn't told as that request's finish.
    /// What it said by then.
    async fn answer_request(&self, engine: &BotEngine, session: &str) -> Option<String> {
        let request = self.to_tell(engine, session).await;
        self.kept().let_go_of(session).await;
        let request = request?;
        let said = request.report();
        let note = super::told::Note::answering(Some(request));
        self.kept().note_told(session, note, None).await;
        said
    }

    /// Who's to hear what `data` `said` before it was stopped, though nothing of it was waited for.
    pub(super) fn to_hear_what_it_said(&self, data: &Value, said: Option<&str>) -> Option<String> {
        said?;
        (wakes_of(data).contains(&"finished") && !is_archived(data)).then(|| started_by(data).map(str::to_owned))?
    }

    /// Who's to hear that the user stopped `data`: its starter, when it follows its finishes and
    /// still waits on it (a turn under way, a usage limit, its finish held, not sent yet or still to
    /// come after an earlier report, a wake-up of its own, or a question); none for one stopped already and not set going since. `known`:
    /// what it has going, as found already. Asked before it's stopped.
    async fn lead_waiting_on(
        &self,
        engine: &BotEngine,
        data: &Value,
        known: Option<&Going>,
    ) -> Option<String> {
        let id = data["id"].as_str().unwrap_or_default();
        let starter = started_by(data)?;
        let kept = self.kept();
        if !wakes_of(data).contains(&"finished")
            || is_archived(data)
            || kept.stopped().await.contains_key(id)
        {
            return None;
        }
        let told = kept.told().await.unwrap_or_default();
        // (Told of, and still to finish: its final report is waited on.)
        let held = [&told["waiting"][id], &told["held"][id], &told["sessions"][id]["open"]]
            .iter()
            .any(|kept| super::truthy(kept));
        let address = format!("(address {id})");
        let to_be_told = kept
            .waiting_for(starter)
            .await
            .is_some_and(|waiting| waiting.lines.iter().any(|line| line.contains(&address)));
        let waits = match known {
            Some(going) => going.holds,
            None => working_now(engine).await.contains(id) || engine.waits_at_limit(id).await || asking_now(engine, id).await,
        };
        let early = held || to_be_told || self.has_wake_ups(id);
        (early || waits).then(|| starter.to_owned())
    }

    /// Stop on a conversation someone started: as `stop_work`, its lead told the user stopped it.
    /// None for one that isn't someone's work, and for a Stop that comes once another turn than
    /// the one it's for (`turn`) is under way: its work goes on, so only its queue is held.
    async fn stop_conversation(
        &self,
        session: &str,
        items: Vec<String>,
        turn: Option<String>,
    ) -> Option<Result<Value, Refusal>> {
        let engine = self.list.engine().work_engine();
        let data = engine.session_data(session).await.ok()?;
        started_by(&data)?;
        if let Some(turn) = &turn {
            // (Paused first, so nothing that waits begins meanwhile.)
            if let Err(refusal) = self.list.engine().pause_for_user(session, false).await {
                return Some(Err(refusal));
            }
            let now = engine.current_turn(session).await;
            if now.is_some_and(|now| now != *turn && !items.contains(&now)) {
                return None;
            }
        }
        let lead = self.lead_waiting_on(&engine, &data, None).await;
        let stopped = self.stop_work(&engine, session, StoppedBy::User, items, turn).await;
        if let Ok((_, said)) = &stopped {
            if let Some(lead) = lead.or_else(|| self.to_hear_what_it_said(&data, said.as_deref())) {
                self.tell_starters(&[(lead, self.stopped_line(&data, said.as_deref()))]).await;
            }
            // (Stopped at rest, its row changes all the same: a bot's work bar shows it stopped.)
            if let Some(bot) = works_for(&data) {
                self.records.note_changed(bot);
            }
        }
        Some(stopped.map(|(state, _)| state))
    }

    /// A bot's work stopped (Stop All): each session of it at work, asking, or waiting on a timer
    /// or a usage limit, and the bot's own turn, since it would only start them again. Each lead
    /// hears once, in one message, which you stopped; the bot itself as it goes on, its queue held
    /// until then. How many were stopped.
    pub async fn stop_bot_work(&self, bot: &str) -> Result<usize, Refusal> {
        let Some(here) = BotHere::read(&self.bots, bot) else {
            return Err(Refusal::new(
                StatusCode::NOT_FOUND,
                "There's no such bot here.",
            ));
        };
        let Some(engine) = self.list.engine().bot_engine() else {
            let down = "The coding agents on this computer aren't answering.";
            return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, down));
        };
        let (own, engine_here) = (here.session.as_str(), self.list.engine());
        // A due reset mustn't start the bot while its sessions are stopped.
        let _ = engine_here.pause_for_user(own, true).await;
        let all = work_sessions(&engine).await.unwrap_or_default();
        let work = all.iter().filter(|data| works_for(data) == Some(bot));
        let (working, turns) = self.at_work_now(&engine).await;
        let (mut stopped, mut told) = (0, Vec::new());
        for data in work {
            let id = data["id"].as_str().unwrap_or_default();
            let Some(going) = self.going(&engine, id, (&working, &turns)).await else {
                continue;
            };
            let lead = self.lead_waiting_on(&engine, data, Some(&going)).await;
            let Ok((_, said)) = self.stop_work(&engine, id, going.stopped_by(), Vec::new(), None).await else {
                continue;
            };
            stopped += 1;
            if let Some(lead) = lead.or_else(|| self.to_hear_what_it_said(data, said.as_deref())) {
                told.push((lead, self.stopped_line(data, said.as_deref())));
            }
        }
        if told.iter().any(|(starter, _)| starter == own) {
            let _ = engine_here.pause_for_user(own, false).await;
        }
        self.forget_wakes(own).await;
        if working.contains(own) {
            let by = if turns.contains(own) { StoppedBy::User } else { StoppedBy::UserAtRest };
            let _ = self
                .stop_work(&engine, own, by, Vec::new(), None)
                .await;
        }
        // Stopped leads hear from their own lead; the bot still hears as it goes on.
        let marked = self.kept().stopped().await;
        told.retain(|(starter, _)| starter == own || !marked.contains_key(starter));
        self.tell_starters(&told).await;
        // Its work on your other computers too: each is told, now or once it's back.
        let name = here
            .described
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.stop_work_elsewhere(own, name);
        self.records.note_changed(bot);
        Ok(stopped)
    }
}

/// Stop on a row, as `Work::stop_conversation`.
pub struct Stops(pub Work);

impl WorkStops for Stops {
    fn stop<'a>(&'a self, session: &'a str, items: Vec<String>, turn: Option<String>) -> WorkStopped<'a> {
        Box::pin(self.0.stop_conversation(session, items, turn))
    }

    fn note_changed(&self, bot: &str) {
        self.0.records.note_changed(bot);
    }
}
