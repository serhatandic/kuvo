//! A provisional conversation title, taken only from the first message the person sent.

use super::{FORMAT, SessionStore, TRANSCRIPT, read_header};
use crate::accounts::Provider;
use kuvo_store::{files, sqlite};
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{io, sync::LazyLock, time::Duration};

const SOURCE: &str = "firstMessageTitleHash";

/// A box from before this field may have renamed the conversation and kept the field.
fn fingerprint(title: &str) -> String {
    hex::encode(Sha256::digest(title))
}

fn untitled(header: &Map<String, Value>) -> bool {
    header
        .get("title")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty())
}

pub(crate) fn accepts_agent_title(header: &Map<String, Value>) -> bool {
    untitled(header)
        || header
            .get(SOURCE)
            .and_then(Value::as_str)
            .is_some_and(|hash| {
                header
                    .get("title")
                    .and_then(Value::as_str)
                    .is_some_and(|title| fingerprint(title) == hash)
            })
}

pub(crate) fn set_title(header: &mut Map<String, Value>, title: String) {
    header.remove(SOURCE);
    header.insert("title".into(), title.into());
}

impl SessionStore {
    /// Called on delivery, including steers. Test the first row's ID so an opening picture
    /// without words doesn't let the next message name the conversation.
    pub(crate) async fn title_from_message(
        &self,
        id: &str,
        row: &Value,
    ) -> io::Result<Option<String>> {
        let Some(header) = self.read(id).await? else {
            return Ok(None);
        };
        let fields = header.shared_fields();
        if !untitled(fields)
            || fields
                .get("model")
                .and_then(|model| model["providerID"].as_str())
                .and_then(Provider::of_model)
                .is_none_or(|provider| provider.kind.titles_itself())
        {
            return Ok(None);
        }
        let Some(title) = first_words(row) else {
            return Ok(None);
        };
        let Some(message) = row["id"].as_str().map(str::to_owned) else {
            return Ok(None);
        };
        let session = id.to_owned();
        self.mutate_existing_with(id, move |folder| {
            let Some(header) = read_header(folder, &session)? else {
                return Ok(None);
            };
            let mut fields = header.into_fields();
            if !untitled(&fields) {
                return Ok(None);
            }
            let db = sqlite::open_agent_index(&folder.join(TRANSCRIPT), Duration::from_secs(1))
                .map_err(io::Error::other)?;
            let first: bool = db
                .query_row(
                    "SELECT ?1 IS (SELECT id FROM message
                 WHERE json_extract(body, '$.type') = 'user'
                 AND json_extract(body, '$.metadata.kuvo.note') IS NULL
                 AND json_extract(body, '$.metadata.kuvo.wake') IS NULL
                 ORDER BY position LIMIT 1)",
                    [message],
                    |row| row.get(0),
                )
                .map_err(io::Error::other)?;
            if !first {
                return Ok(None);
            }
            fields.insert(SOURCE.into(), fingerprint(&title).into());
            fields.insert("title".into(), title.clone().into());
            files::write_atomic(
                &folder.join("session.json"),
                &serde_json::to_vec(&FORMAT.encode(fields))?,
            )?;
            Ok(Some(title))
        })
        .await
        .map(Option::flatten)
    }
}

/// What the person wrote in `row`, without what Kuvo adds for the agent: who the named agents are,
/// code review comments, where the files are.
pub(crate) fn written(row: &Value) -> Option<&str> {
    let words = row["metadata"]["kuvo"]["parts"]["words"].as_str().or_else(|| row["text"].as_str())?;
    let begins = words.lines().next().unwrap_or_default().trim();
    (!matches!(begins, "<attached-files>" | "<named-agents>" | "<from-phone>")).then_some(words)
}

fn first_words(row: &Value) -> Option<String> {
    static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"!\[[^\]]*\]\([^)]*\)|\[([^\]]+)\]\([^)]*\)|\[Image \d+\]|^\s*(?:\d+[.)]|[-+>#]+)\s+|[*~\x60]+"
    ).unwrap()
    });
    const LIMIT: usize = 48;
    let parts = &row["metadata"]["kuvo"]["parts"];
    let mut line = written(row)?.lines().next()?.to_owned();
    // The attachments are ordered by their byte offsets in the displayed words.
    for file in row["attachments"].as_array().into_iter().flatten().rev() {
        let written = &file["written"];
        if let (Some(start), Some(end)) = (written["start"].as_u64(), written["end"].as_u64()) {
            let range = start as usize..end as usize;
            if line.get(range.clone()).is_some() {
                line.replace_range(range, " ");
            }
        }
    }
    for agent in parts["agents"].as_array().into_iter().flatten() {
        if let Some(name) = agent["name"].as_str() {
            line = line
                .replace(&format!("@{name}"), " ")
                .replace(&format!("&{name}"), " ");
        }
    }
    let clean = MARKUP.replace_all(&line, "$1");
    let mut title = String::new();
    for word in clean.split_whitespace() {
        let word = word.trim_matches('_');
        if word.is_empty()
            || word.starts_with('@')
            || (word.starts_with('&') && word.len() > 1)
            || word == "#"
        {
            continue;
        }
        if title.is_empty() {
            title.extend(word.chars().take(LIMIT));
        } else if title.chars().count() + 1 + word.chars().count() <= LIMIT {
            title.push(' ');
            title.push_str(word);
        } else {
            break;
        }
    }
    let title = title.trim_matches(|c: char| !c.is_alphanumeric());
    (!title.is_empty()).then(|| title.to_owned())
}
