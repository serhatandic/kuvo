//! One preview per bot conversation. The existing session list invalidates
//! it. A single batch wakes both list publishers when the words change.
use std::collections::HashMap;
use std::sync::Mutex;

use kuvo_engine::{BotEngine, SessionCatalog};
use kuvo_store::bot_turns::{self, Says};
use serde_json::Value;

use super::Bots;
use crate::preview;

#[derive(Default)]
pub(super) struct Replies(Mutex<HashMap<String, Preview>>);

struct Preview {
    session: String,
    updated: u64,
    running: bool,
    text: Option<Reply>,
    /// The turn's end it was read up to: an earlier message is `text` already.
    upto: Option<String>,
}

/// The start of what a bot said last, in plain words.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reply {
    /// As its row has room for it.
    pub line: String,
    /// A few lines of it.
    pub start: String,
}

impl Reply {
    fn of(text: &str) -> Option<Self> {
        Some(Self { line: preview::line(text)?, start: preview::start(text)? })
    }
}

impl Bots {
    pub(super) fn replies(
        &self,
        catalog: &SessionCatalog,
        own: &HashMap<String, String>,
    ) -> HashMap<String, Reply> {
        let mut cache = self.inner.replies.0.lock().expect("bot replies");
        cache.retain(|id, _| own.contains_key(id));
        let mut batch = Vec::new();
        let mut ready = HashMap::new();
        for (id, session) in own {
            let Some(row) = catalog.row(session) else {
                continue;
            };
            if row.flag("away") || row.flag("archived") {
                continue;
            }
            let updated = row.updated();
            let running = catalog.at_work(session);

            if let Some(old) = cache.get_mut(id).filter(|old| old.session == *session) {
                if let Some(text) = &old.text {
                    ready.insert(id.clone(), text.clone());
                }
                // Never follow a streaming answer. Read once when it ends.
                if running {
                    old.running = true;
                    continue;
                }
                if !old.running && old.updated == updated {
                    continue;
                }
            }
            batch.push((id.clone(), session.clone(), updated, running));
        }
        if batch.is_empty() {
            return ready;
        }
        let (Ok(runtime), Some(engine)) = (
            tokio::runtime::Handle::try_current(),
            self.inner.engine.bot_engine(),
        ) else {
            return ready;
        };
        for (id, session, updated, running) in &batch {
            let text = ready.get(id).cloned();
            let upto = cache.get(id).filter(|old| old.session == *session).and_then(|old| old.upto.clone());
            cache.insert(
                id.clone(),
                Preview {
                    session: session.clone(),
                    updated: *updated,
                    running: *running,
                    text,
                    upto,
                },
            );
        }
        let bots = self.clone();
        runtime.spawn(async move {
            let mut changed = false;
            for (id, session, updated, _) in batch {
                let upto = {
                    let cache = bots.inner.replies.0.lock().expect("bot replies");
                    cache.get(&id).and_then(|entry| entry.upto.clone())
                };
                let result = read(&engine, &session, upto).await;
                let mut cache = bots.inner.replies.0.lock().expect("bot replies");
                let Some(entry) = cache.get_mut(&id) else {
                    continue;
                };
                if entry.session != session || entry.updated != updated {
                    continue;
                }
                match result {
                    Some(read) => {
                        // (Nothing said since: what it said last stands.)
                        if !read.known {
                            changed |= entry.text != read.text;
                            entry.text = read.text;
                        }
                        entry.upto = read.upto;
                    }
                    None => {
                        cache.remove(&id);
                    }
                }
            }
            if changed {
                bots.changed();
            }
        });
        ready
    }
}

/// What a read found: the bot's last message, or that it said nothing since the read before
/// (`known`), and the end of the newest turn it read.
struct Read {
    text: Option<Reply>,
    known: bool,
    upto: Option<String>,
}

// Read newest first, one local page at a time, back to the last turn that is a message
// (`kuvo_store::bot_turns`), or to where the last read began: quiet work, a group chat's turn and
// a partial answer are none. A long turn can span many pages.
async fn read(engine: &BotEngine, session: &str, known: Option<String>) -> Option<Read> {
    const PAGE: u32 = 32;
    let mut page = engine.agent_recent(session, PAGE).await?;
    let mut cursor = None;
    let mut history = History { known, ..History::default() };
    loop {
        let done = page.len() < PAGE as usize;
        let before = page
            .last()
            .and_then(|row| row["id"].as_str())
            .map(str::to_owned);
        let (text, known) = match history.page(page, done) {
            Some(Found::Message(reply)) => (Some(reply), false),
            Some(Found::Known) => (None, true),
            None if done => (None, false),
            None => {
                let before = before.filter(|id| Some(id) != cursor.as_ref())?;
                page = engine.agent_before(session, &before, PAGE).await?;
                cursor = Some(before);
                continue;
            }
        };
        return Some(Read { text, known, upto: history.upto });
    }
}

#[derive(Debug, PartialEq)]
enum Found {
    Message(Reply),
    Known,
}

#[derive(Default)]
struct History {
    /// The turn that ended last of those left to read, newest first, from its end.
    turn: Vec<Value>,
    known: Option<String>,
    upto: Option<String>,
}

impl History {
    fn page(&mut self, rows: Vec<Value>, done: bool) -> Option<Found> {
        for mut row in rows {
            if row["type"] == "idle" {
                let id = row["id"].as_str().map(str::to_owned);
                self.turn.push(row.clone());
                if self.turn.len() > 1 {
                    // (One that went on after a usage limit is the same turn still.)
                    if !bot_turns::begins(&self.turn, 0) {
                        continue;
                    }
                    self.turn.pop();
                    if let Some(reply) = self.message() {
                        return Some(Found::Message(reply));
                    }
                    self.turn = vec![row];
                }
                if id.is_some() && id == self.known {
                    return Some(Found::Known);
                }
                if self.upto.is_none() {
                    self.upto = id;
                }
            } else if !self.turn.is_empty() {
                // (What its steps read or printed says nothing here.)
                for part in row["content"].as_array_mut().into_iter().flatten().filter(|part| part["type"] == "tool") {
                    part["state"]["content"] = Value::Null;
                    part["state"]["metadata"] = Value::Null;
                }
                self.turn.push(row);
            }
        }
        if done { self.message().map(Found::Message) } else { None }
    }

    fn message(&self) -> Option<Reply> {
        let ended = !self.turn.is_empty() && bot_turns::says(&self.turn, 0, true) == Says::Message;
        ended.then(|| Reply::of(&bot_turns::last_words(&self.turn, 0)))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn list_preview_is_one_plain_reply_from_the_bots_own_chat() {
        let reply =
            |text: &str| json!({"type":"assistant","content":[{"type":"text","text":text}]});
        let end = json!({"type":"idle"});
        let group = json!({"type":"user","metadata":{"kuvo":{"groupChatGrant":{}}}});
        let rows = vec![
            reply("Still typing"),
            end.clone(),
            reply("Group only"),
            group,
            end.clone(),
            reply("## **Ready**\n- See [the report](https://example.org/a_(b)) and `notes`."),
            json!({"type":"user"}),
            end.clone(),
            reply("Earlier"),
        ];
        let mut history = History::default();
        assert_eq!(history.page(rows[..3].to_vec(), false), None);
        let Some(Found::Message(ready)) = history.page(rows[3..].to_vec(), true) else { panic!("a message") };
        assert_eq!(ready.line, "Ready See the report and notes.");
        let Some(Found::Message(long)) = History::default().page(vec![end, reply(&"あ".repeat(200))], true) else { panic!("a message") };
        assert_eq!((long.line.chars().count(), long.start.chars().count()), (96, 200));
        assert!(long.line.ends_with('…'));
    }

    /// Quiet work leaves the line at the last message, however much of it came since, and reads no
    /// further back than the read before did.
    #[test]
    fn quiet_work_leaves_the_last_message() {
        let mut rows: Vec<Value> = Vec::new();
        for n in 0..3 {
            rows.push(json!({"type":"idle","id":format!("end_{n}"),"outcome":"succeeded"}));
            rows.push(json!({"type":"assistant","time":{"completed":1},"content":[{"type":"text","text":"All quiet."}]}));
            rows.push(json!({"type":"user","text":"[Wake-up] Check"}));
        }
        rows.push(json!({"type":"idle","id":"end_said","outcome":"succeeded"}));
        rows.push(json!({"type":"assistant","content":[{"type":"text","text":"[for you] The build broke."}]}));
        rows.push(json!({"type":"user","text":"[Wake-up] Check"}));
        kuvo_store::bot_note::read(&mut rows);
        let mut history = History::default();
        let Some(Found::Message(said)) = history.page(rows.clone(), true) else { panic!("a message") };
        assert_eq!((said.line.as_str(), history.upto.as_deref()), ("The build broke.", Some("end_0")));
        let mut again = History { known: Some("end_1".to_owned()), ..History::default() };
        assert_eq!(again.page(rows[..4].to_vec(), false), Some(Found::Known));
        assert_eq!(again.upto.as_deref(), Some("end_0"));
    }
}
