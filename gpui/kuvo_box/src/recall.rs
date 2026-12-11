//! A message you sent, as ↑ in the composer brings it back (#838): its words as you wrote them
//! (each file's `[name]` in them, as the composer writes it), where what was pasted is in them, the
//! agents it named with "&", and the files it went with, by the addresses its box gives them (#5597).
//! Read from what the box already says of the conversation's messages (their parts, and the files
//! each carries: `attachments`, each with its `uri`) and of its queue (`attached`): no history is
//! kept apart from the conversation itself.

use serde_json::Value;

use crate::attachments::How;
use crate::messages::UserMessage;
use crate::parts::{File, Pasted};
use crate::pictures::{file_uri, part_of};
use crate::queue::Item;

/// One of yours, to put back in the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recalled {
    /// The message's id: one listed twice (waiting in the queue, and in the conversation) once.
    pub id: String,
    pub words: String,
    pub pasted: Vec<Pasted>,
    /// Each file it carried, named as its words write it; one with no address (`uri` empty) is one
    /// its box keeps nowhere, which can't be read back.
    pub files: Vec<File>,
    /// The agents it named, each as its words write it ("&Mira") with its session.
    pub named: Vec<(String, String)>,
}

/// `user`, where it's yours to bring back: never one of the box's notes, another agent's letter,
/// a wake-up, or an answer to a widget; nor one with neither words nor files.
pub fn of_message(user: &UserMessage) -> Option<Recalled> {
    if user.is_box_note() || user.is_letter() {
        return None;
    }
    let parts = user.parts();
    if parts.widget.is_some() {
        return None;
    }
    let files: Vec<File> = match &user.attachments {
        // (Each file its box says it carries, by the address its box says it's opened by. One
        // known by its name alone can't come back.)
        Some(said) => said
            .iter()
            .filter_map(|each| {
                let uri = match (&each.uri, each.file, &each.path) {
                    // (By the address its box gives, where it keeps it (#5597); one carried in the
                    // message, by its file's own bytes. One its box keeps nowhere has none: it's
                    // listed still, so bringing it back says it couldn't come, by name, and a send
                    // waits as for any that can't be read.)
                    (Some(Some(uri)), _, _) => uri.clone(),
                    (Some(None), Some(n), _) => user.files.get(n).and_then(uri_of).unwrap_or_default(),
                    (Some(None), None, _) => String::new(),
                    // COMPAT(2027-03-11): a box before #5597 says no address: one in the message by its
                    // place there, one on its box's disk by its path. Goes with that box, as the
                    // app's stand-in plays it.
                    (None, Some(n), _) => user.files.get(n).and_then(uri_of)?,
                    (None, None, Some(path)) => file_uri(path),
                    (None, None, None) => return None,
                };
                Some(File { uri, name: Some(each.name.clone()) })
            })
            .collect(),
        // COMPAT(2027-03-11): a box before #5557 doesn't say a message's files: they're read as the
        // conversation draws them (`attachments::of_message`). Goes with that reading.
        None => crate::attachments::of_message(user)
            .carried
            .into_iter()
            .filter_map(|file| {
                let uri = match &file.how {
                    How::Picture(id) => match id.strip_prefix(user.id.as_str()) {
                        Some(rest) if rest.starts_with('#') => rest[1..].parse::<usize>().ok().and_then(|n| user.files.get(n)).and_then(uri_of)?,
                        Some(rest) if rest.starts_with('@') => file_uri(&rest[1..]),
                        _ => return None,
                    },
                    How::Path(path) => file_uri(path),
                    How::Here(_) | How::Bare { .. } => return None,
                };
                Some(File { uri, name: Some(file.name) })
            })
            .collect(),
    };
    if parts.words.trim().is_empty() && files.is_empty() {
        return None;
    }
    let named = parts.agents.iter().map(|agent| (format!("&{}", agent.name.trim_start_matches(['&', '@'])), agent.session.clone())).collect();
    Some(Recalled { id: user.id.clone(), words: parts.words, pasted: parts.pasted, files, named })
}

/// A message waiting in the conversation's queue, where it's yours (not another agent's letter, a
/// wake-up or a note): its words and the files its box keeps for it.
pub fn of_item(item: &Item) -> Option<Recalled> {
    if !item.is_yours() || (item.words.trim().is_empty() && item.attached.is_empty()) {
        return None;
    }
    Some(Recalled { id: item.id.clone(), words: item.words.clone(), pasted: Vec::new(), files: item.attached.clone(), named: Vec::new() })
}

/// A file of the message's own: its address as the message keeps it (the bytes it carries, a
/// `data:` address, for one carried inline), never decided here.
fn uri_of(file: &Value) -> Option<String> {
    let part = part_of(file);
    if let Some(data) = file.get("data").and_then(Value::as_str).filter(|data| !data.is_empty()) {
        let mime = if part.mime.is_empty() { "application/octet-stream" } else { part.mime.as_str() };
        return Some(if data.starts_with("data:") { data.to_owned() } else { format!("data:{mime};base64,{data}") });
    }
    part.uri.map(str::to_owned)
}
