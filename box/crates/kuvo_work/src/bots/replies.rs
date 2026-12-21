//! One preview per bot conversation. The existing session list invalidates
//! it. A single batch wakes both list publishers when the words change.
use std::collections::HashMap;
use std::sync::Mutex;

use kuvo_engine::{BotEngine, SessionCatalog};
use markdown::{ParseOptions, mdast::Node, to_mdast};
use serde_json::Value;

use super::Bots;
use crate::work::watch::turns;

#[derive(Default)]
pub(super) struct Replies(Mutex<HashMap<String, Preview>>);

struct Preview {
    session: String,
    updated: u64,
    running: bool,
    text: Option<String>,
}

impl Bots {
    pub(super) fn replies(
        &self,
        catalog: &SessionCatalog,
        own: &HashMap<String, String>,
    ) -> HashMap<String, String> {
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
            cache.insert(
                id.clone(),
                Preview {
                    session: session.clone(),
                    updated: *updated,
                    running: *running,
                    text,
                },
            );
        }
        let bots = self.clone();
        runtime.spawn(async move {
            let mut changed = false;
            for (id, session, updated, _) in batch {
                let result = read(&engine, &session).await;
                let mut cache = bots.inner.replies.0.lock().expect("bot replies");
                let Some(entry) = cache.get_mut(&id) else {
                    continue;
                };
                if entry.session != session || entry.updated != updated {
                    continue;
                }
                match result {
                    Some(text) => {
                        changed |= entry.text != text;
                        entry.text = text;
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

// Read newest first, one local page at a time. A long turn can span many
// pages. Retain only its most recent text and the requests needed to tell
// a private group turn apart. Never relay tool output or a partial answer.
async fn read(engine: &BotEngine, session: &str) -> Option<Option<String>> {
    const PAGE: u32 = 32;
    let mut page = engine.agent_recent(session, PAGE).await?;
    let mut cursor = None;
    let mut history = History::default();
    loop {
        let done = page.len() < PAGE as usize;
        let before = page
            .last()
            .and_then(|row| row["id"].as_str())
            .map(str::to_owned);
        if let Some(reply) = history.page(page, done) {
            return Some(Some(reply));
        }
        if done {
            return Some(None);
        }
        let before = before.filter(|id| Some(id) != cursor.as_ref())?;
        page = engine.agent_before(session, &before, PAGE).await?;
        cursor = Some(before);
    }
}

#[derive(Default)]
struct History {
    ended: bool,
    requests: Vec<Value>,
    text: Option<String>,
}

impl History {
    fn page(&mut self, rows: Vec<Value>, done: bool) -> Option<String> {
        for row in rows {
            match row["type"].as_str() {
                Some("idle") => {
                    if let Some(reply) = self.finish() {
                        return Some(reply);
                    }
                    self.ended = true;
                }
                Some("user") if self.ended => self.requests.push(row),
                Some("assistant") if self.ended && self.text.is_none() => {
                    self.text = turns::final_message(&[row]);
                }
                _ => {}
            }
        }
        if done { self.finish() } else { None }
    }

    fn finish(&mut self) -> Option<String> {
        let requests = std::mem::take(&mut self.requests);
        let text = self.text.take()?;
        if turns::group_chat_only(&requests) {
            return None;
        }
        let tree = to_mdast(&text, &ParseOptions::gfm()).ok()?;
        let mut line = String::new();
        plain_text(&tree, &mut line);
        let plain = line.split_whitespace().collect::<Vec<_>>().join(" ");
        (!plain.is_empty()).then(|| turns::cut(&plain, 96))
    }
}

// Keep link labels and image descriptions, never the markup or destinations.
// Separate blocks without putting spaces between adjacent inline runs.
fn plain_text(node: &Node, line: &mut String) {
    match node {
        Node::Text(text) => line.push_str(&text.value),
        Node::InlineCode(code) => line.push_str(&code.value),
        Node::Code(code) => {
            line.push_str(&code.value);
            line.push(' ');
        }
        Node::Image(image) => line.push_str(&image.alt),
        Node::ImageReference(image) => line.push_str(&image.alt),
        Node::Break(_) => line.push(' '),
        _ => {
            for child in node.children().into_iter().flatten() {
                plain_text(child, line);
            }
            if matches!(
                node,
                Node::Heading(_) | Node::Paragraph(_) | Node::TableCell(_)
            ) {
                line.push(' ');
            }
        }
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
        assert_eq!(
            history.page(rows[3..].to_vec(), true).as_deref(),
            Some("Ready See the report and notes.")
        );
        let long = History::default()
            .page(vec![end, reply(&"あ".repeat(200))], true)
            .unwrap();
        assert_eq!(long.chars().count(), 96);
        assert!(long.ends_with('…'));
    }
}
