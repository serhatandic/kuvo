//! What an agent did for one of its messages in a group chat: the steps of the turn that posted it,
//! read from its own conversation. The message that gave it the turn names what it posted
//! (`metadata.kuvo.groupChatPosted`).
use serde_json::Value;
use std::io;

use super::bot_turns::newest_of;
use crate::Engine;

/// How many rows are read at a time, and how far back it's looked for.
const READ: u32 = 200;
const MOST: usize = 4_000;

/// Something an agent posted to a group chat.
#[derive(Clone, Debug)]
pub enum GroupPost {
    /// A message, by its place in the chat.
    Message(u64),
    /// A result, by its id.
    Result(String),
}

/// Whether `row` gave the turn that posted `post` to the group chat `chat`.
fn posted(row: &Value, chat: &str, post: &GroupPost) -> bool {
    row["metadata"]["kuvo"]["groupChatPosted"].as_array().into_iter().flatten().any(|each| {
        each["groupChat"]["id"] == chat
            && match post {
                GroupPost::Message(sequence) => each["sequence"] == *sequence,
                GroupPost::Result(result) => each["result"] == *result,
            }
    })
}

impl Engine {
    /// The agent's rows of the turn in `session` that posted `post` to the group chat
    /// `chat`, as a page has them: newest first, none before that turn or after what the person
    /// wrote in it. `None` where that turn isn't found.
    pub async fn group_steps(&self, session: &str, chat: &str, post: &GroupPost) -> io::Result<Option<Vec<Value>>> {
        let Some(source) = self.agent_source() else { return Ok(None) };
        let mut rows = source.recent(session, READ).await?;
        let mut from = 0;
        let at = loop {
            if let Some(at) = rows[from..].iter().position(|row| posted(row, chat, post)) {
                break from + at;
            }
            let more = (rows.len() - from) >= READ as usize && rows.len() < MOST;
            let Some(last) = rows.last().filter(|_| more).and_then(|row| row["id"].as_str()).map(str::to_owned) else { return Ok(None) };
            from = rows.len();
            rows.extend(source.before(session, &last, READ).await?.unwrap_or_default());
        };
        let turn: Vec<Value> = rows.drain(newest_of(&rows, at)..at).collect();
        let mut steps = self.shown_rows(session, turn).await;
        steps.retain(|row| row["type"] == "assistant");
        // (In the bot's own chat that has its rows left out: here they're what's asked for.)
        for row in &mut steps {
            if let Some(kuvo) = row["metadata"]["kuvo"].as_object_mut() {
                kuvo.remove("groupTurn");
            }
        }
        Ok(Some(steps))
    }
}
