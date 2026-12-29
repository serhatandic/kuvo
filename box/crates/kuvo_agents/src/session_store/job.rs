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

    /// Called before delivery. A steer can follow another whose receipt is
    /// still pending. Count it once, even if its row arrives during this read.
    pub(crate) async fn job_note(&self, home: &Path, id: &str, steer: Option<(&str, &[String])>) -> Option<String> {
        let given = self.given_job(home, id).await?;
        let count = if given { GIVEN } else { EMPTY };
        let mut messages = std::collections::BTreeSet::new();
        if let Some((current, handing)) = steer {
            for input in self.line(id).await.ok()?? {
                if input.id == current { break; }
                if (handing.contains(&input.id) || input.steer_receipt.as_ref().is_some_and(|r| r.taken || r.under_way))
                    && input.card_answer.is_none() && job_message(&input.row())
                {
                    messages.insert(input.id);
                }
            }
        }
        let prior = self.user_rows(id, count, MessageOrder::OldestFirst, job_message).await.ok()?;
        for row in prior { messages.insert(row["id"].as_str()?.to_owned()); }
        if messages.len() >= count { return None; }
        let key = if given { "starting" } else if messages.len() + 1 == EMPTY { "fifth" } else { "empty" };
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

    #[tokio::test]
    async fn the_starting_job_belongs_to_new_bots_and_only_the_first_three_personal_messages() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let bot = home.join("bots/bot_a");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("bin/bot-words.json"), br#"{"jobNotes":{"starting":"Given","empty":"Empty","fifth":"Last"}}"#).unwrap();
        let store = SessionStore::new(home.join("agents/sessions"));
        let id = "ses_test";
        std::fs::write(bot.join("session"), id).unwrap();
        let header = json!({"id":id,"time":{"created":1},"location":{"directory":home},"metadata":{"kuvo":{"bot":"bot_a"}}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let describe = |fields: Value| std::fs::write(bot.join("bot.json"), fields.to_string()).unwrap();
        describe(json!({"job":"Watch releases"}));
        assert!(store.job_note(home, id, None).await.is_none(), "existing bot");
        describe(json!({"startingJob":true,"job":"Watch releases"}));
        store.write_messages(id, vec![
            json!({"type":"synthetic","id":"hello","text":"Greet the user."}),
            json!({"type":"user","id":"made","text":"Watch releases","metadata":{"kuvo":{"person":true,"jobStart":true}}}),
            json!({"type":"user","id":"agent","text":"Check that","metadata":{"kuvo":{"person":false}}}),
            json!({"type":"user","id":"wake","text":"[Wake-up] Time","metadata":{"kuvo":{"wake":{"summary":"Time"}}}}),
        ]).await.unwrap();
        for n in 1..=4 {
            assert_eq!(store.job_note(home, id, None).await.as_deref(), (n <= 3).then_some("Given"));
            let msg = format!("msg_{n}");
            assert!(!store.starting_job(home, id, &msg).await);
            store.write_messages(id, vec![json!({"type":"user","id":msg,"text":"Help","metadata":{"kuvo":{"person":true}}})]).await.unwrap();
            assert_eq!(store.starting_job(home, id, &msg).await, n <= 3);
        }
        assert!(!store.starting_job(home, id, "made").await);
        describe(json!({"startingJob":false,"job":""}));
        assert_eq!(store.job_note(home, id, None).await.as_deref(), Some("Last"));
        // Two steers sent together. The first hasn't got a receipt yet.
        store.edit_line(id, |line| {
            for name in ["five", "six"] {
                line.inputs.push(crate::inbox::Input::new(name.into(), "Help".into(), vec![], crate::inbox::Delivery::Steer));
            }
            ((), true)
        }).await.unwrap();
        assert_eq!(store.job_note(home, id, Some(("five", &[]))).await.as_deref(), Some("Last"));
        assert!(store.job_note(home, id, Some(("six", &["five".into()]))).await.is_none());
        // If the agent refused the first, it no longer takes a place.
        assert_eq!(store.job_note(home, id, Some(("six", &[]))).await.as_deref(), Some("Last"));
        assert!(!store.starting_job(home, id, "msg_1").await);
    }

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
