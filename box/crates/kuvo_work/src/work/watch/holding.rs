//! The starter gets two turns to answer. A handoff or an inability to take the
//! question releases it immediately. The session's own card is always available.

use kuvo_engine::{BotEngine, WakeEngine};

use super::*;

/// How long a message neither waiting nor read may still be between the two.
const BETWEEN: Duration = Duration::from_secs(2);

impl Work {
    /// As `hand_on`, of what `session` asks as it was read (`asks_in`).
    pub(crate) async fn hand_on_asked(&self, engine: &BotEngine, session: &Value, asked: &Value) {
        let id = session["id"].as_str().unwrap_or_default();
        let asker = asked["asker"].as_str().unwrap_or(id);
        self.hand_on(engine, id, asker, asked["id"].as_str().unwrap_or_default())
            .await;
    }

    /// `ask` of `session` (`asker`: it, or its subagent) is the person's from now on: it shows
    /// everywhere, and they're told once.
    pub(crate) async fn hand_on(&self, engine: &BotEngine, session: &str, asker: &str, ask: &str) {
        if !Kept::new(&self.home.join("run"))
            .hand_on(session, ask)
            .await
        {
            return;
        }
        let Some((permissions, questions)) = engine.asks(asker).await else {
            return;
        };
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

    /// Re-check the exact news that reached the starter, never an unrelated idle event.
    pub(super) async fn look_at_held(&self, starter: Option<&str>) {
        let Some(engine) = self.work().list.engine().bot_engine() else {
            return;
        };
        let Some(wake) = self.work().list.engine().agents_wake_engine() else {
            return;
        };
        let _one = self.inner.held_looks.lock().await;
        self.return_turns(&engine, &wake, starter).await;
        for (asker, ask) in engine.waiting_asks() {
            let Some(session) = self.conversation_of(&engine, &asker).await else {
                continue;
            };
            let Some(its) =
                started_by(&session).filter(|its| starter.is_none_or(|starter| starter == *its))
            else {
                continue;
            };
            if !wakes_of(&session).contains(&"asks") {
                continue;
            }
            let id = session["id"].as_str().unwrap_or_default();
            let told = self.kept().session_told(id).await;
            if told.ask_handed_on.contains(&ask) || told.ask_news_suppressed.contains(&ask) {
                continue;
            }
            let (state, repeated) = match Self::session(&engine, its).await {
                Err(()) => continue,
                Ok(None) => self.remote_turn(its, &told, &ask),
                Ok(Some(lead)) if is_archived(&lead) => (Turn::Blocked, false),
                Ok(Some(_)) => {
                    let reminder = told.ask_reminder.get(&ask);
                    let Some(news) = reminder.or_else(|| told.ask_news.get(&ask)) else {
                        if !told.told_ask(Some(&ask)) || told.ask_news_pending.contains(&ask) {
                            continue;
                        }
                        // Older releases didn't record a message. Don't strand their asks.
                        self.work().hand_on(&engine, id, &asker, &ask).await;
                        continue;
                    };
                    (
                        self.turn(&engine, &wake, its, news).await,
                        reminder.is_some(),
                    )
                }
            };
            match state {
                Turn::Waiting => {}
                Turn::Ended if !repeated => {
                    let Some(open) = open_asks::current(&engine, id).await else {
                        continue;
                    };
                    let Some(item) = open.iter().find(|item| item.ask.id() == ask) else {
                        continue;
                    };
                    if self
                        .kept()
                        .remind(its, id, &ask, item.line(self.work(), &session))
                        .await
                    {
                        let (watcher, its) = (self.clone(), its.to_owned());
                        tokio::spawn(async move {
                            watcher.send(&its).await;
                        });
                    }
                }
                Turn::Ended | Turn::Blocked => self.work().hand_on(&engine, id, &asker, &ask).await,
            }
        }
    }

    /// The conversation `id` is, or is a subagent in.
    async fn conversation_of(&self, engine: &BotEngine, id: &str) -> Option<Value> {
        let mut session = Self::session(engine, id).await.ok()??;
        for _ in 0..5 {
            let Some(parent) = session["parentID"].as_str().map(str::to_owned) else {
                break;
            };
            session = Self::session(engine, &parent).await.ok()??;
        }
        Some(session)
    }

    pub(super) async fn turn(
        &self,
        engine: &BotEngine,
        wake: &WakeEngine,
        starter: &str,
        news: &str,
    ) -> Turn {
        if wake.stopped(starter).await || engine.blocked_on_ask(starter) {
            return Turn::Blocked;
        }
        match self.has_news(engine, wake, starter, news).await {
            Some(turn) => turn,
            None => {
                tokio::time::sleep(BETWEEN).await;
                self.has_news(engine, wake, starter, news)
                    .await
                    .unwrap_or(Turn::Ended)
            }
        }
    }

    /// None only in the gap between the queue and the transcript, or after an interrupted turn.
    async fn has_news(
        &self,
        engine: &BotEngine,
        wake: &WakeEngine,
        starter: &str,
        news: &str,
    ) -> Option<Turn> {
        let Ok(waits) = wake.waiting(starter).await else {
            return Some(Turn::Waiting);
        };
        if waits.contains_key(news) || self.kept().on_its_way(starter, news).await {
            return Some(Turn::Waiting);
        }
        let running = Self::at_work(engine, starter).await;
        let Some(rows) = engine.agent_recent(starter, turns::TURN_READ).await else {
            return Some(Turn::Waiting);
        };
        // Newest first. A later turn might already be running.
        let read = rows.iter().position(|row| row["id"] == news);
        let ended = rows.iter().position(|row| row["type"] == "idle");
        if read.is_some_and(|read| ended.is_some_and(|ended| ended < read)) {
            return Some(Turn::Ended);
        }
        running.then_some(Turn::Waiting)
    }
}

pub(super) enum Turn {
    Waiting,
    Ended,
    Blocked,
}
