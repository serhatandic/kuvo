//! A provisional name on delivery, then one title after an answer. A rename wins over both.

use super::{FORMAT, SessionStore};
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

fn provisional(header: &Map<String, Value>) -> bool {
    untitled(header)
        || header.get(SOURCE).and_then(Value::as_str).is_some_and(|hash| {
            header
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|title| fingerprint(title) == hash)
        })
}

pub(crate) fn set_title(header: &mut Map<String, Value>, title: String) {
    header.remove(SOURCE);
    header.remove(FILE);
    header.remove(REQUEST);
    header.insert("title".into(), title.into());
}

fn takes_words(header: &Map<String, Value>) -> bool {
    (untitled(header) || header.get(FILE) == Some(&Value::Bool(true)) && provisional(header))
        && !kuvo_store::bot_note::is_bot(&Value::Object(header.clone()))
}

impl SessionStore {
    /// Delivery has marked the saved files and paths on this row, including their positions in
    /// the displayed words. Only a file fallback yields to another message.
    pub(crate) async fn title_from_message(&self, id: &str, row: &Value) -> io::Result<Option<String>> {
        let Some(header) = self.read(id).await? else {
            return Ok(None);
        };
        let fields = header.shared_fields();
        if !takes_words(fields) {
            return Ok(None);
        }
        // A session handed a task without a name keeps the task's words. It never asks a model.
        let starter = fields
            .get("metadata")
            .and_then(|meta| meta["kuvo"]["startedBy"].as_str());
        let marks = &row["metadata"]["kuvo"];
        let task = starter.is_some()
            && starter == marks["parts"]["mail"]["session"].as_str()
            && marks["parts"]["words"].is_string()
            && marks["wake"].is_null()
            && marks["note"].is_null();
        if !task && !typed(row) {
            return Ok(None);
        }
        let words = first_words(row);
        let file = words.is_none();
        let Some(title) = words.or_else(|| file_name(&row["attachments"][0])) else {
            return Ok(None);
        };
        self.edit_title(id, move |fields| {
            if !takes_words(fields) || file && !untitled(fields) {
                return None;
            }
            let changed = fields.get("title").and_then(Value::as_str) != Some(title.as_str());
            fields.insert("title".into(), title.clone().into());
            if !task {
                fields.insert(SOURCE.into(), fingerprint(&title).into());
            }
            if file {
                fields.insert(FILE.into(), true.into());
            } else {
                fields.remove(FILE);
            }
            Some(changed.then_some(title))
        })
        .await
        .map(Option::flatten)
    }
}

fn file_name(file: &Value) -> Option<String> {
    let name = file["name"].as_str()?.trim();
    if file["kind"] == "picture"
        && (name == "Attachment"
            || name.starts_with("Pasted Image ")
            || name == "Pasted Image.png"
            || file["path"]
                .as_str()
                .is_some_and(|path| path.contains("/transcript-pictures/"))
                && name
                    .split('.')
                    .next()
                    .is_some_and(|stem| stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit())))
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
            !text.starts_with("[Group chat \"") && !kuvo_store::message_origin::has_automated_opening(text)
        })
}

/// What the person wrote in `row`, without what Kuvo adds for the agent: who the named agents are,
/// code review comments, where the files are.
pub(crate) fn written(row: &Value) -> Option<&str> {
    let words = row["metadata"]["kuvo"]["parts"]["words"]
        .as_str()
        .or_else(|| row["text"].as_str())?;
    let begins = words.lines().next().unwrap_or_default().trim();
    (!matches!(begins, "<attached-files>" | "<named-agents>" | "<from-phone>")).then_some(words)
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
        if let Some(marker) = ["```", "~~~"].into_iter().find(|marker| line.starts_with(marker)) {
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
                "<attached-files>" | "<named-agents>" | "<from-widget>" | "<review-comments>" | "<from-phone>"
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
            r"!\[[^\]]*\]\([^)]*\)|\[([^\]]+)\]\([^)]*\)|\[Image \d+\]|^\s*(?:\d+[.)]|[-+>#]+)\s+|[*~\x60]+",
        )
        .unwrap()
    });
    const LIMIT: usize = 48;
    let clean = MARKUP.replace_all(line, "$1");
    let mut title = String::new();
    for word in clean.split_whitespace() {
        let word = word.trim_matches('_');
        if word.is_empty() || word.starts_with('@') || (word.starts_with('&') && word.len() > 1) || word == "#" {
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

/// Persist the claim before asking. A restart or a second answer while the call is out must
/// never spend the same request again. Only a transient failure can release the first claim.
const REQUEST: &str = "titleRequest";

pub(crate) fn can_request(fields: &Map<String, Value>) -> bool {
    fields.get(REQUEST).is_none_or(|state| state == "retry") && accepts_agent_title(fields)
}

pub(crate) fn accepts_agent_title(fields: &Map<String, Value>) -> bool {
    let metadata = fields.get("metadata").unwrap_or(&Value::Null);
    let kuvo = &metadata["kuvo"];
    provisional(fields)
        && fields.get("parentID").is_none_or(Value::is_null)
        && fields.get("revert").is_none_or(Value::is_null)
        && metadata["kuvoSubagent"] != true
        && [
            "startedBy",
            "by",
            "groupChatAdmission",
            "groupChatTask",
            "groupChatGrant",
        ]
        .iter()
        .all(|key| kuvo[*key].is_null())
        && !kuvo_store::bot_note::is_bot(&Value::Object(fields.clone()))
}

impl SessionStore {
    async fn edit_title<T: Send + 'static>(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Map<String, Value>) -> Option<T> + Send + 'static,
    ) -> io::Result<Option<T>> {
        self.mutate_existing_with_access(id, false, move |folder, header| {
            let mut fields = header.into_fields();
            let Some(result) = edit(&mut fields) else {
                return Ok(None);
            };
            files::write_atomic_confirmed(
                &folder.join("session.json"),
                &serde_json::to_vec(&FORMAT.encode(fields))?,
            )?;
            Ok(Some(result))
        })
        .await
        .map(Option::flatten)
    }

    /// None when already taken, otherwise whether this is the first try.
    pub(crate) async fn claim_title(&self, id: &str, model: Option<Value>) -> io::Result<Option<bool>> {
        self.edit_title(id, move |fields| {
            if !can_request(fields) || fields.get("model") != model.as_ref() {
                return None;
            }
            Some(fields.insert(REQUEST.into(), "sent".into()).is_none())
        })
        .await
    }

    pub(crate) async fn retry_title(&self, id: &str) -> io::Result<()> {
        self.edit_title(id, |fields| {
            if fields.get(REQUEST)?.as_str()? != "sent" || !accepts_agent_title(fields) {
                return None;
            }
            fields.insert(REQUEST.into(), "retry".into());
            Some(())
        })
        .await
        .map(drop)
    }

    pub(crate) async fn finish_title(&self, id: &str, title: String) -> io::Result<bool> {
        self.edit_title(id, move |fields| {
            if !accepts_agent_title(fields) {
                return None;
            }
            let changed = fields.get("title").and_then(Value::as_str) != Some(title.as_str());
            set_title(fields, title);
            Some(changed)
        })
        .await
        .map(Option::unwrap_or_default)
    }
}
