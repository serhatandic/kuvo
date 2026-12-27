//! The last page of a conversation carried from a peer, without large inline attachments.

use std::{io, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use kuvo_store::peer_copies::{self, CONVERSATION, CONVERSATIONS, PeerCopies};

use crate::{directory::ComputerKey, reach::Millis, setup_lists::copy_path};

const MAX_MESSAGES_BYTES: usize = 2 * 1024 * 1024;
const INLINE_BYTES: usize = 4096;

#[derive(Deserialize, Serialize)]
pub struct Page {
    pub at: Millis,
    pub data: Vec<Value>,
}

pub fn valid_session(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|suffix| {
        (1..=95).contains(&suffix.len())
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

pub fn load(run: &Path, key: &ComputerKey, session: &str) -> Option<Page> {
    if !valid_session(session) { return None; }
    serde_json::from_value(peer_copies::read(&copy_path(run, key, ""), &format!("{CONVERSATION}{session}"))?).ok()
}

/// The conversation follow owner calls this after receiving a complete newest page.
pub fn keep(run: &Path, key: &ComputerKey, session: &str, mut page: Page) -> io::Result<()> {
    if !valid_session(session) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = format!("{CONVERSATION}{session}");
    let mut copies = PeerCopies::open(&copy_path(run, key, "")).map_err(io::Error::other)?;
    if copies.field(&name, "at").ok().flatten().and_then(|at| at.as_i64()).is_some_and(|before| before > page.at) {
        return Ok(());
    }
    let mut bytes = 0;
    let mut count = 0;
    for value in &mut page.data {
        bytes += without_inline(value);
        if bytes > MAX_MESSAGES_BYTES {
            break;
        }
        count += 1;
    }
    page.data.truncate(count);
    copies.keep(&name, &serde_json::to_value(&page)?, Some((CONVERSATION, CONVERSATIONS))).map_err(io::Error::other)
}

fn without_inline(value: &mut Value) -> usize {
    fn trim(value: &mut Value) {
        match value {
            Value::String(text) if text.len() > INLINE_BYTES && text.starts_with("data:") => {
                text.truncate(text.find(',').map_or(0, |comma| comma + 1));
            }
            Value::Object(fields) => fields.values_mut().for_each(trim),
            Value::Array(items) => items.iter_mut().for_each(trim),
            _ => {}
        }
    }
    trim(value);
    serde_json::to_vec(value).map_or(MAX_MESSAGES_BYTES, |bytes| bytes.len() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The last page of a conversation on a computer that's off, as 0.7.2 kept it.
    #[test]
    fn a_page_kept_by_an_earlier_kuvo_is_there_after_the_update() {
        let home = tempfile::tempdir().unwrap();
        let (run, key) = (home.path().join("run"), [7; 32]);
        let file = copy_path(&run, &key, "conversations/ses_a.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, json!({"at": 5, "data": [{"id": "msg_a"}]}).to_string()).unwrap();
        assert_eq!(load(&run, &key, "ses_a").unwrap().data, [json!({"id": "msg_a"})]);
        kuvo_store::replaced::remove(home.path()).unwrap();
        assert!(!file.exists());
        assert_eq!(load(&run, &key, "ses_a").unwrap().data, [json!({"id": "msg_a"})]);
    }
}
