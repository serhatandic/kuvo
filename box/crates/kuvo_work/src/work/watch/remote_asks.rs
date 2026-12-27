//! A session knows whether its question is still open. Only the starter's
//! computer knows when the turn that read it ends. Tie the two together by
//! the existing letter ID, including across a restart on either computer.

use super::{
    holding::Turn,
    told::{AskLetter, SessionTold, TurnReceipt},
    *,
};
use kuvo_engine::AskTurn;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Watching {
    peer: String,
    session: String,
    starter: String,
    message: String,
}

impl Work {
    pub(in crate::work) async fn note_ask_letters(
        &self,
        asks: Vec<AskLine>,
        mut delivery: AskLetter,
    ) -> std::io::Result<()> {
        self.kept()
            .save_receipt(move |told| {
                for item in asks {
                    let Some(row) = told["sessions"].get_mut(&item.session) else {
                        continue;
                    };
                    let Ok(mut its) = serde_json::from_value::<SessionTold>(row.clone()) else {
                        continue;
                    };
                    if !its.asks.contains(&item.ask)
                        || its
                            .ask_letters
                            .get(&item.ask)
                            .is_some_and(|prior| prior.id == delivery.id)
                    {
                        continue;
                    }
                    its.ask_news_pending.retain(|pending| pending != &item.ask);
                    delivery.reminder = item.reminder;
                    its.ask_letters.insert(item.ask, delivery.clone());
                    *row = json!(its);
                }
            })
            .await
    }

    pub(super) async fn ask_turn(
        &self,
        peer: String,
        letter: String,
        turn: AskTurn,
    ) -> std::io::Result<()> {
        match turn {
            AskTurn::Delivered {
                session,
                starter,
                message,
            } => {
                let watching = Watching {
                    peer,
                    session,
                    starter,
                    message,
                };
                self.kept()
                    .save_receipt(move |told| {
                        told["askTurns"][letter] = json!(watching);
                    })
                    .await?;
                self.returning.store(true, Ordering::Release);
            }
            AskTurn::Ended { blocked } => {
                let run = self.home.join("run");
                self.kept()
                    .save_receipt(move |told| {
                        // A single letter may carry several questions. Old receipts
                        // cannot release a newer question or its reminder.
                        let Some(rows) = told["sessions"].as_object_mut() else {
                            return;
                        };
                        for row in rows.values_mut() {
                            let Some(letters) =
                                row.get_mut("askLetters").and_then(Value::as_object_mut)
                            else {
                                continue;
                            };
                            for entry in letters.values_mut() {
                                if entry["id"] != letter || !entry["receipt"].is_null() {
                                    continue;
                                }
                                // A move redirects a pending note. Its new owner is
                                // recorded by the outbox before the next delivery.
                                let redirected = || {
                                    entry["starter"]
                                        .as_str()
                                        .and_then(|starter| {
                                            kuvo_peers::calls::known_home(&run, starter)
                                        })
                                        .is_some_and(|key| kuvo_wire::keys::encode(&key) == peer)
                                };
                                if entry["peer"] == peer || redirected() {
                                    entry["peer"] = json!(peer);
                                    entry["receipt"] = json!(if blocked {
                                        TurnReceipt::Blocked
                                    } else {
                                        TurnReceipt::Ended
                                    });
                                }
                            }
                        }
                    })
                    .await?;
            }
        }
        self.ask_turns.notify_one();
        Ok(())
    }
}

impl Watcher {
    pub(super) async fn return_turns(
        &self,
        engine: &BotEngine,
        wake: &WakeEngine,
        starter: Option<&str>,
    ) {
        if !self.work().returning.load(Ordering::Acquire) {
            return;
        }
        let Some(told) = self.kept().told().await else {
            return;
        };
        let Some(turns) = told["askTurns"].as_object() else {
            return;
        };
        let mut sent = Vec::new();
        for (letter, watch) in turns {
            let Ok(watch) = serde_json::from_value::<Watching>(watch.clone()) else {
                continue;
            };
            if starter.is_some_and(|id| id != watch.starter) {
                continue;
            }
            let turn = match Self::session(engine, &watch.starter).await {
                Err(()) => continue,
                Ok(Some(lead)) if !is_archived(&lead) => {
                    self.turn(engine, wake, &watch.starter, &watch.message)
                        .await
                }
                _ => Turn::Blocked,
            };
            if !matches!(turn, Turn::Waiting)
                && self.work().return_ask_turn(
                    &watch.peer,
                    &watch.session,
                    letter,
                    matches!(turn, Turn::Blocked),
                )
            {
                sent.push(letter.clone());
            }
        }
        if !sent.is_empty() {
            let returning = self.work().returning.clone();
            self.kept()
                .change_told(
                    move |told| {
                        if let Some(turns) = told["askTurns"].as_object_mut() {
                            for id in sent {
                                turns.remove(&id);
                            }
                            returning.store(!turns.is_empty(), Ordering::Release);
                        }
                    },
                    None,
                    now(),
                )
                .await;
        }
    }

    pub(super) fn remote_turn(&self, starter: &str, told: &SessionTold, ask: &str) -> (Turn, bool) {
        let view = self.work().peers.view();
        let Some(peer) = self.work().box_of(starter, &view) else {
            return (Turn::Blocked, false);
        };
        let now = self.work().peers.now();
        let row = view
            .peer_sessions(&peer.key)
            .and_then(|rows| rows.iter().find(|row| row.id == starter));
        if view.listed_away(&peer.key, now)
            || row.is_some_and(|row| row.facts.archived == Some(true))
            || view.held_nowhere(
                kuvo_peers::directory::RecordScope::Session,
                starter,
                &kuvo_wire::keys::encode(&peer.key),
                now,
            )
        {
            return (Turn::Blocked, false);
        }
        let Some(letter) = told.ask_letters.get(ask) else {
            // News sent before this computer updated has no letter to watch.
            // Give it the one reminder, unless the first delivery is still pending.
            if told.told_ask(Some(ask))
                && !told.ask_news_pending.iter().any(|pending| pending == ask)
            {
                return (Turn::Ended, told.ask_reminder.contains_key(ask));
            }
            return (Turn::Waiting, false);
        };
        let state = match letter.receipt {
            Some(TurnReceipt::Ended) => Turn::Ended,
            Some(TurnReceipt::Blocked) => Turn::Blocked,
            None if letter.legacy
                || (view
                    .confirmed_announcement(&kuvo_wire::keys::encode(&peer.key))
                    .is_some()
                    && !view.advertises(&peer.key, kuvo_peers::calls::ASK_TURN)) =>
            {
                // COMPAT(2027-03-11): beta 105 sends no turn receipts. Use an
                // updated, resting row, never its cached idle before the letter.
                let turn = view.peer_turn(starter, now);
                if view.peer_paused(&peer.key, starter, now)
                    || turn.as_ref().is_some_and(|turn| turn.asked.is_some())
                {
                    Turn::Blocked
                } else if row.is_some_and(|row| json!(row.facts.updated) != letter.before)
                    && turn.is_some_and(|turn| !turn.at_work)
                {
                    Turn::Ended
                } else {
                    Turn::Waiting
                }
            }
            None => Turn::Waiting,
        };
        (state, letter.reminder)
    }
}
