//! Who has what a started session asks (`kuvo_engine`'s `asks::whose`). It's its starter's from the
//! start. It's handed on to the person once the starter says so (answer_ask), once the turn that
//! read it is over with it still open, or where the starter can't take it: it's gone or archived,
//! or its queue is held, as at a usage limit. That's looked at as anything of it changes, and as
//! the box starts, never by a clock.

use kuvo_engine::{BotEngine, WakeEngine};

use super::*;

/// How long a message neither waiting nor read may still be between the two.
const BETWEEN: Duration = Duration::from_secs(2);

impl Work {
    /// As `hand_on`, of what `session` asks as it was read (`asks_in`).
    pub(crate) async fn hand_on_asked(&self, engine: &BotEngine, session: &Value, asked: &Value) {
        let id = session["id"].as_str().unwrap_or_default();
        let asker = asked["asker"].as_str().unwrap_or(id);
        self.hand_on(engine, id, asker, asked["id"].as_str().unwrap_or_default()).await;
    }

    /// `ask` of `session` (`asker`: it, or its subagent) is the person's from now on: it shows
    /// everywhere, and they're told once.
    pub(crate) async fn hand_on(&self, engine: &BotEngine, session: &str, asker: &str, ask: &str) {
        if !Kept::new(&self.home.join("run")).hand_on(session, ask).await {
            return;
        }
        let Some((permissions, questions)) = engine.asks(asker).await else { return };
        let asked = |asks: Vec<Value>| asks.into_iter().find(|each| each["id"] == ask);
        if let Some(permission) = asked(permissions) {
            self.news("permission.asked", permission, Value::Null);
        } else if let Some(question) = asked(questions) {
            self.news("form.created", question, Value::Null);
        }
    }
}

impl Watcher {
    /// Something changed that can change who has what's asked: looked at once for all that
    /// changes at about the same time.
    pub(super) fn held_changed(&self) {
        if self.inner.held_look_due.swap(true, Ordering::AcqRel) {
            return;
        }
        let watcher = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(GATHER).await;
            watcher.inner.held_look_due.store(false, Ordering::Release);
            watcher.look_at_held(None).await;
        });
    }

    /// Hands on each ask its starter is done with, or can't take: only `starter`'s, where given.
    pub(super) async fn look_at_held(&self, starter: Option<&str>) {
        let Some(engine) = self.work().list.engine().bot_engine() else { return };
        let asking = engine.waiting_asks();
        if asking.is_empty() {
            return;
        }
        // (One look at a time: two would tell the person of the same ask as they pass.)
        let _one = self.inner.held_looks.lock().await;
        for (asker, ask) in asking {
            let Some(session) = self.conversation_of(&engine, &asker).await else { continue };
            let Some(its) = started_by(&session).filter(|its| starter.is_none_or(|starter| starter == *its)) else { continue };
            let id = session["id"].as_str().unwrap_or_default();
            if wakes_of(&session).contains(&"asks") && !self.still_holds(&engine, its, id, &ask).await {
                self.work().hand_on(&engine, id, &asker, &ask).await;
            }
        }
    }

    /// The conversation `id` is, or is a subagent in.
    async fn conversation_of(&self, engine: &BotEngine, id: &str) -> Option<Value> {
        let mut session = Self::session(engine, id).await.ok()??;
        for _ in 0..5 {
            let Some(parent) = session["parentID"].as_str().map(str::to_owned) else { break };
            session = Self::session(engine, &parent).await.ok()??;
        }
        Some(session)
    }

    /// Whether `ask` of `session` is still `starter`'s to answer. What can't be read now says yes:
    /// it's looked at again.
    async fn still_holds(&self, engine: &BotEngine, starter: &str, session: &str, ask: &str) -> bool {
        let Some(wake) = self.work().list.engine().agents_wake_engine() else { return true };
        match Self::session(engine, starter).await {
            Err(()) => return true,
            // (On another computer: as that one lists it.)
            Ok(None) => return engine.bot_elsewhere(starter),
            Ok(Some(lead)) if is_archived(&lead) => return false,
            Ok(Some(_)) => {}
        }
        let told = self.kept().session_told(session).await;
        if told.ask_news_suppressed.iter().any(|each| each == ask) {
            // (It went with a stop: shown, and no news.)
            return true;
        }
        let Some(news) = told.ask_news.get(ask) else {
            // (Still to be told, unless the news of it was let go of.)
            return !told.told_ask(Some(ask)) || told.ask_news_pending.iter().any(|each| each == ask);
        };
        match self.has_news(engine, &wake, starter, news).await {
            Some(holds) => holds,
            None => {
                tokio::time::sleep(BETWEEN).await;
                self.has_news(engine, &wake, starter, news).await.unwrap_or(false)
            }
        }
    }

    /// Whether `starter` still has the message `news` to read, or is in the turn that read it; none
    /// where neither can be seen now, as between the two, or after a turn a restart ended.
    async fn has_news(&self, engine: &BotEngine, wake: &WakeEngine, starter: &str, news: &str) -> Option<bool> {
        let Ok(waits) = wake.waiting(starter).await else { return Some(true) };
        let running = Self::at_work(engine, starter).await;
        if waits.contains_key(news) {
            // (It goes at its next step, or begins a turn, unless its queue is held.)
            return Some(running || !wake.stopped(starter).await);
        }
        if self.kept().on_its_way(starter, news).await {
            return Some(true);
        }
        let Some(rows) = engine.agent_recent(starter, turns::TURN_READ).await else { return Some(true) };
        // (Newest first: the end of a turn before the message itself, and that turn is over.)
        let read = rows.iter().position(|row| row["id"] == news);
        let ended = rows.iter().position(|row| row["type"] == "idle");
        if read.is_some_and(|read| ended.is_some_and(|ended| ended < read)) {
            return Some(false);
        }
        running.then_some(true)
    }
}
