//! A provisional conversation title, from the first words the person sends.

use super::{FORMAT, SessionStore};
use crate::accounts::Provider;
use kuvo_store::files;
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{io, sync::LazyLock};

const SOURCE: &str = "firstMessageTitleHash";

/// A box from before this field may have renamed the conversation and kept the field.
fn fingerprint(title: &str) -> String {
    hex::encode(Sha256::digest(title))
}

const FILE: &str = "firstMessageTitleFile";

fn untitled(header: &Map<String, Value>) -> bool {
    header
        .get("title")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty())
}

pub(crate) fn accepts_agent_title(header: &Map<String, Value>) -> bool {
    if kuvo_store::bot_note::is_bot(&Value::Object(header.clone())) {
        return false;
    }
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
    header.remove(FILE);
    header.insert("title".into(), title.into());
}

fn takes_words(header: &Map<String, Value>) -> bool {
    (untitled(header) || header.get(FILE) == Some(&Value::Bool(true)))
        && accepts_agent_title(header)
        && header
            .get("model")
            .and_then(|model| model["providerID"].as_str())
            .and_then(Provider::of_model)
            .is_some_and(|provider| !provider.kind.titles_itself())
}

impl SessionStore {
    /// Delivery has marked the saved files and paths on this row, including their positions in
    /// the displayed words. Only a file fallback yields to another message.
    pub(crate) async fn title_from_message(
        &self,
        id: &str,
        row: &Value,
    ) -> io::Result<Option<String>> {
        if !typed(row)
            || !self
                .read(id)
                .await?
                .is_some_and(|header| takes_words(header.shared_fields()))
        {
            return Ok(None);
        }
        let words = first_words(row);
        let file = words.is_none();
        let Some(title) = words.or_else(|| file_name(&row["attachments"][0])) else {
            return Ok(None);
        };
        self.mutate_existing_with_access(id, false, move |folder, header| {
            let mut fields = header.into_fields();
            if !takes_words(&fields) || file && !untitled(&fields) {
                return Ok(None);
            }
            let changed = fields.get("title").and_then(Value::as_str) != Some(title.as_str());
            set_title(&mut fields, title.clone());
            fields.insert(SOURCE.into(), fingerprint(&title).into());
            if file {
                fields.insert(FILE.into(), true.into());
            }
            files::write_atomic(
                &folder.join("session.json"),
                &serde_json::to_vec(&FORMAT.encode(fields))?,
            )?;
            Ok(changed.then_some(title))
        })
        .await
        .map(Option::flatten)
    }
}

fn file_name(file: &Value) -> Option<String> {
    let name = file["name"].as_str()?.trim();
    if file["kind"] == "picture"
        && (name == "Attachment" || name.starts_with("Pasted Image ") || name == "Pasted Image.png")
    {
        return Some("Picture".into());
    }
    (!name.is_empty()).then(|| {
        name.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(48)
            .collect()
    })
}

/// Whether a row is the person's own words: not another agent's message, a wake-up, a group
/// chat's work or one of Kuvo's notes.
pub(crate) fn typed(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    kuvo_store::message_origin::persons_word(row)
        && [
            "news",
            "groupChatGrant",
            "groupCard",
            "note",
            "wake",
            "nativeCompletion",
        ]
        .iter()
        .all(|mark| marks[*mark].is_null())
        && marks["parts"]["mail"].is_null()
        && row["text"].as_str().is_some_and(|text| {
            !text.starts_with("[Group chat \"")
                && !kuvo_store::message_origin::has_automated_opening(text)
        })
}

/// What the person wrote in `row`, without what Kuvo adds for the agent: who the named agents are,
/// code review comments, where the files are.
pub(crate) fn written(row: &Value) -> Option<&str> {
    let words = row["metadata"]["kuvo"]["parts"]["words"]
        .as_str()
        .or_else(|| row["text"].as_str())?;
    let begins = words.lines().next().unwrap_or_default().trim();
    (!matches!(
        begins,
        "<attached-files>" | "<named-agents>" | "<from-phone>"
    ))
    .then_some(words)
}

fn first_words(row: &Value) -> Option<String> {
    let mut words = without_labels(row)?;
    for agent in row["metadata"]["kuvo"]["parts"]["agents"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(name) = agent["name"].as_str() {
            words = words
                .replace(&format!("@{name}"), " ")
                .replace(&format!("&{name}"), " ");
        }
    }
    let mut fence = None;
    for line in words.lines().map(str::trim) {
        if let Some(marker) = fence {
            if line.starts_with(marker) && line.trim_start_matches(marker).trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if let Some(marker) = ["```", "~~~"]
            .into_iter()
            .find(|marker| line.starts_with(marker))
        {
            fence = Some(marker);
        } else if !line.starts_with('>')
            && let Some(title) = line_title(line)
        {
            return Some(title);
        }
    }
    None
}

pub(crate) fn without_labels(row: &Value) -> Option<String> {
    let words = written(row)?;
    // Offsets are bytes in the entire message, including any CRLF.
    let mut line: String = words
        .split_inclusive('\n')
        .take_while(|line| {
            !matches!(
                line.trim(),
                "<attached-files>"
                    | "<named-agents>"
                    | "<from-widget>"
                    | "<review-comments>"
                    | "<from-phone>"
            )
        })
        .collect();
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
    Some(line)
}

fn line_title(line: &str) -> Option<String> {
    static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"!\[[^\]]*\]\([^)]*\)|\[([^\]]+)\]\([^)]*\)|\[Image \d+\]|^\s*(?:\d+[.)]|[-+>#]+)\s+|[*~\x60]+"
    ).unwrap()
    });
    const LIMIT: usize = 48;
    let clean = MARKUP.replace_all(line, "$1");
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
