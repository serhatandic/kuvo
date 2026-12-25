//! A bot runs on its conversation's model. `bot.json` keeps that too, for where the conversation
//! can't be asked (the list, a move, a computer whose coding agents are down), and follows it here:
//! the chat's own picker, a switch by an agent and an account that moved change only the
//! conversation.

use std::collections::HashMap;

use kuvo_engine::BotEngine;
use serde_json::{Value, json};

use super::{Bots, edit, here::{self, BotHere}, job::stamp, make::bot_model};

impl Bots {
    /// Follow the model of every bot's conversation, from the first list on.
    pub fn follow_models(&self) -> tokio::task::JoinHandle<()> {
        let bots = self.clone();
        tokio::spawn(async move {
            let mut changes = bots.changes();
            let mut sessions = bots.inner.sessions.clone();
            // Each bot's conversation, and the model it's known to be on.
            let mut seen: HashMap<String, (String, Option<Value>)> = HashMap::new();
            let (mut again, mut first) = (true, true);
            loop {
                changes.borrow_and_update();
                let list = bots.inner.sessions.catalog();
                if again {
                    seen = crate::wakes::folder::names(&bots.inner.bots).iter()
                        .filter_map(|id| BotHere::read(&bots.inner.bots, id))
                        .map(|here| { let kept = here.described.get("model").and_then(bot_model); (here.id, (here.session, kept)) })
                        .collect();
                }
                let mut left = false;
                for (id, (session, was)) in &mut seen {
                    let Some(now) = list.bot_model(session).and_then(bot_model) else { continue };
                    if was.as_ref() != Some(&now) {
                        // (As this starts, when it was switched isn't known.)
                        match bots.follow_model(id, session, !first).await {
                            true => *was = Some(now),
                            false => left = true,
                        }
                    }
                }
                first = false;
                again = tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)), if left => false,
                    result = changes.changed() => if result.is_err() { break } else { true },
                    listed = sessions.changed_beyond_moments() => if listed { false } else { break },
                };
            }
        })
    }

    /// Whether that's settled: not while its conversation can't be read or it's moving.
    async fn follow_model(&self, id: &str, session: &str, switched: bool) -> bool {
        let Some(engine) = self.inner.engine.bot_engine() else { return false };
        let _one = self.one_at_a_time(session).await;
        // (One that's gone or on its way is nobody's to follow here: what brings it back says so.)
        let Ok((here, _claim)) = self.claimed(id) else { return true };
        match self.keep_model(&engine, &here, switched).await {
            Ok(changed) => {
                if changed {
                    self.forget_model_names();
                    self.changed();
                }
                true
            }
            Err(error) => {
                eprintln!("Kuvo could not keep the model of {id}: {error}");
                false
            }
        }
    }

    /// `here`'s description says the model its conversation is on; whether it said another. Under
    /// the bot's claim. `switched`: that's a change made just now, later than an edit still held.
    pub(super) async fn keep_model(&self, engine: &BotEngine, here: &BotHere, switched: bool) -> std::io::Result<bool> {
        let header = engine.session_data(&here.session).await.map_err(|error| std::io::Error::other(error.0))?;
        let Some(model) = bot_model(&header["model"]).filter(|model| model["providerID"] != "auto") else {
            return Ok(false);
        };
        if edit::same_model(Some(&model), here.described.get("model")) {
            return Ok(false);
        }
        here::change_description(&here.folder, |now| {
            let Some(mut now) = now else { return Ok(None) };
            if switched {
                let mut times = edit::times_of(&here.folder, &now)?;
                edit::note_edited(&mut times, &["model"], None);
                now.insert("edited".into(), Value::Object(times));
            }
            now.insert("model".into(), model);
            now.insert("updated".into(), json!(stamp()));
            Ok(Some(now))
        }, true)?;
        Ok(true)
    }
}
