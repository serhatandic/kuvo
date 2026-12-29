//! A new bot's first exchanges with the person. Read the beginning of the
//! conversation so that undoing a message also undoes its place in the count.

use std::path::Path;

use kuvo_store::{bot_turns::job_message, files::text_of};
use serde_json::Value;

use super::{MessageOrder, SessionStore};

const GIVEN: usize = 3;
const EMPTY: usize = 5;

impl SessionStore {
    /// None for Chief, existing bots and sessions that don't own the bot.
    async fn given_job(&self, home: &Path, id: &str) -> Option<bool> {
        let header = self.read(id).await.ok()??;
        let folder = crate::bot_memory::bot_folder(home, id, header.shared_fields())?;
        let bot: Value = serde_json::from_str(&text_of(&folder.join("bot.json"))?).ok()?;
        let given = bot["startingJob"].as_bool()?;
        let has_job = [&bot["job"], &bot["offlineJob"]["line"], &bot["offlineJob"]["details"]]
            .into_iter().any(|v| v.as_str().is_some_and(|s| !s.is_empty()));
        (given == has_job && bot["primarySetup"].is_null()).then_some(given)
    }

    /// Called before delivery. Queued messages, including this one, don't count.
    pub(crate) async fn job_note(&self, home: &Path, id: &str) -> Option<String> {
        let given = self.given_job(home, id).await?;
        let count = if given { GIVEN } else { EMPTY };
        let prior = self.user_rows(id, count, MessageOrder::OldestFirst, job_message).await.ok()?;
        if prior.len() >= count { return None; }
        let key = if given { "starting" } else if prior.len() + 1 == EMPTY { "fifth" } else { "empty" };
        let file = kuvo_store::home::carried(home, "bot-words.json");
        let words: Value = serde_json::from_str(&text_of(&file)?).ok()?;
        Some(words["jobNotes"][key].as_str()?.to_owned())
    }

    /// By tool time the actual message must be among the first three delivered.
    pub async fn starting_job(&self, home: &Path, id: &str, message: &str) -> bool {
        self.given_job(home, id).await == Some(true)
            && self.user_rows(id, GIVEN, MessageOrder::OldestFirst, job_message).await
                .is_ok_and(|rows| rows.iter().any(|row| row["id"] == message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_persons_delivered_messages_count_toward_a_job() {
        let sent = json!({"type":"user","text":"Watch releases","metadata":{"kuvo":{"person":true}}});
        assert!(job_message(&sent));
        for mark in [
            json!({"person":false,"note":{"from":"Chief"}}), json!({"person":false,"wake":{}}),
            json!({"person":true,"jobStart":true}), json!({"person":true,"questionAnswer":{}}),
            json!({"person":true,"steerPending":true}), json!({"person":true,"withNext":true}),
        ] {
            let mut row = sent.clone();
            row["metadata"]["kuvo"] = mark;
            assert!(!job_message(&row), "{row}");
        }
        let mut row = sent.clone();
        row["delivery"] = json!("queue");
        assert!(!job_message(&row));
        row["delivery"] = json!("steer");
        assert!(job_message(&row));
        row["type"] = json!("synthetic");
        assert!(!job_message(&row));
        let mut mixed = sent;
        mixed["metadata"]["kuvo"]["routineOriginalBytes"] = json!(14);
        mixed["metadata"]["kuvo"]["wake"] = json!({"summary":"Check the board"});
        assert!(job_message(&mixed));
    }
}
