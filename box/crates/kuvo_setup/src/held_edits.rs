//! Bot edits must remain readable on either side of the atomic identity change.
use hmac::{Hmac, Mac};
use kuvo_store::files;
use kuvo_wire::keys::encode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::Sha256;
use std::{
    io,
    path::{Path, PathBuf},
};

/// An edit held here: the bot's computer by its key (empty while this box doesn't know it: one you
/// removed, named by the client in `on`), the change and when each field was given (`times`), or a
/// delete, since when it's held and when it last changed, this version's id, and its seal.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Held {
    pub id: String,
    pub bot: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<Value>,
    pub since: i64,
    pub at: i64,
    /// The bot's name and look, as its computer last told this box by the time this was held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal: Option<String>,
    #[serde(default, rename = "nextSeal", skip_serializing_if = "Option::is_none")]
    pub next_seal: Option<String>,
}

impl Held {
    pub fn deletes(&self) -> bool {
        self.delete == Some(true)
    }

    /// What its seal is of, in order (what it knew of the bot, its scope and why it stopped only
    /// where it has them).
    pub fn sealed_parts(&self) -> Value {
        let mut parts = vec![
            json!(self.id),
            json!(self.bot),
            json!(self.to),
            json!(self.on),
            json!(self.change),
            json!(self.times),
            json!(self.deletes()),
            json!(self.since),
            json!(self.at),
        ];
        parts.extend(self.known.clone());
        parts.extend(self.scope.clone());
        parts.extend(self.stopped.clone().map(Value::String));
        Value::Array(parts)
    }
}

pub fn seal_with(value: &Value, secret: &[u8; 32]) -> String {
    let mut key = Hmac::<Sha256>::new_from_slice(secret).expect("any length is a key");
    key.update(b"kuvo bot edits held");
    let key = key.finalize().into_bytes();
    let mut seal = Hmac::<Sha256>::new_from_slice(&key).expect("any length is a key");
    seal.update(value.to_string().as_bytes());
    encode(&seal.finalize().into_bytes())
}

pub fn sealed(current: Option<&str>, next: Option<&str>, value: &Value, secret: Option<&[u8; 32]>) -> bool {
    let Some(secret) = secret else { return false };
    let seal = seal_with(value, secret);
    [current, next]
        .into_iter()
        .flatten()
        .any(|given| given.len() == seal.len() && given.bytes().zip(seal.bytes()).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0)
}

const PREVIOUS: &str = "This change belongs to the previous setup.";

impl Held {
    /// The selected identity decides whether the edit stopped. A failed join
    /// leaves the previous seal and the previous edit exactly as they were.
    pub fn verified(&mut self, secret: Option<&[u8; 32]>) -> bool {
        if sealed(self.seal.as_deref(), None, &self.sealed_parts(), secret) {
            return true;
        }
        self.stopped.get_or_insert_with(|| PREVIOUS.into());
        sealed(self.next_seal.as_deref(), None, &self.sealed_parts(), secret)
    }
}

// COMPAT(2027-03-11): a beta installer could replace the identity without
// renewing these files. Never sign an unauthenticated edit into a new setup.
fn renewed(name: &str, bytes: &[u8], old: Option<&[u8; 32]>, new: &[u8; 32]) -> Option<Value> {
    let old = old?;
    let mut record: Value = serde_json::from_slice(bytes).ok()?;
    let parts = if name == "refused.json" {
        let refused = &record["refused"];
        if !refused.is_array() || !sealed(record["seal"].as_str(), record["nextSeal"].as_str(), refused, Some(old)) {
            return None;
        }
        let parts = refused.clone();
        record["seal"] = json!(seal_with(&parts, old));
        parts
    } else {
        let mut held: Held = serde_json::from_value(record.clone()).ok()?;
        if name != format!("{}.json", held.bot) || !held.verified(Some(old)) {
            return None;
        }
        // A previous renewal may itself have stopped before finish().
        record["seal"] = json!(seal_with(&held.sealed_parts(), old));
        if held.stopped.is_some() {
            record["stopped"] = json!(held.stopped);
        }
        held.stopped.get_or_insert_with(|| PREVIOUS.into());
        held.sealed_parts()
    };
    record["nextSeal"] = json!(seal_with(&parts, new));
    Some(record)
}

fn set_aside(folder: &Path, name: &str) -> io::Result<()> {
    let aside = folder.join("set-aside");
    files::private_folder(&aside)?;
    let mut dest = aside.join(name);
    for n in 2.. {
        if !dest.try_exists()? {
            break;
        }
        dest = aside.join(format!("{name}.{n}"));
    }
    files::replace_synced(&folder.join(name), &dest)
}

/// Called under HELD_EDITS before the link changes. Only genuine edits may be
/// signed again. Leave them stopped even if the new setup has a bot with the same ID.
pub(crate) fn prepare(folder: &Path, old: Option<&[u8; 32]>, new: &[u8; 32]) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut prepared = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name != "refused.json" && !(name.starts_with("bot_") && name.ends_with(".json")) {
            continue;
        }
        let path = entry.path();
        let bytes = match files::read(&path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(_) => {
                set_aside(folder, name)?;
                continue;
            }
        };
        let Some(record) = renewed(name, &bytes, old, new) else {
            set_aside(folder, name)?;
            continue;
        };
        files::write_secret(&path, &serde_json::to_vec(&record)?)?;
        prepared.push(path);
    }
    Ok(prepared)
}

/// A stop before this leaves both seals readable. Normal writes also retire the old one.
pub(crate) fn finish(prepared: Vec<PathBuf>) -> io::Result<()> {
    for path in prepared {
        let Some(mut record) = files::read_json::<Map<String, Value>>(&path)? else {
            continue;
        };
        if let Some(next) = record.remove("nextSeal") {
            record.insert("seal".into(), next);
            if !record.contains_key("refused") && !record.get("stopped").is_some_and(Value::is_string) {
                record.insert("stopped".into(), PREVIOUS.into());
            }
            files::write_secret(&path, &serde_json::to_vec(&record)?)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_edit_survives_a_stop_on_either_side_of_the_link_change() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("bot_far1.json");
        let mut edit: Held = serde_json::from_value(json!({
            "bot":"bot_far1", "id":"bte_1234567890123456", "to":"other", "delete":true, "since":1, "at":2
        }))
        .unwrap();
        let (old, new) = ([3; 32], [4; 32]);
        files::write_secret(&path, &serde_json::to_vec(&edit).unwrap()).unwrap();
        let bad = folder.path().join("set-aside");
        let unsigned = std::fs::read(&path).unwrap();
        std::fs::write(folder.path().join("refused.json"), b"unreadable").unwrap();
        assert!(prepare(folder.path(), Some(&old), &new).unwrap().is_empty());
        assert_eq!(std::fs::read(bad.join("bot_far1.json")).unwrap(), unsigned);
        assert_eq!(std::fs::read(bad.join("refused.json")).unwrap(), b"unreadable");
        assert!(!path.exists());
        std::fs::write(&path, b"bad").unwrap();
        prepare(folder.path(), Some(&old), &new).unwrap();
        assert_eq!(std::fs::read(bad.join("bot_far1.json")).unwrap(), unsigned);
        assert_eq!(std::fs::read(bad.join("bot_far1.json.2")).unwrap(), b"bad");
        edit.seal = Some(seal_with(&edit.sealed_parts(), &old));
        files::write_secret(&path, &serde_json::to_vec(&edit).unwrap()).unwrap();
        prepare(folder.path(), Some(&old), &[5; 32]).unwrap();
        let prepared = prepare(folder.path(), Some(&old), &new).unwrap();
        let read = || files::read_json::<Held>(&path).unwrap().unwrap();
        let mut previous = read();
        assert!(previous.verified(Some(&old)) && previous.stopped.is_none());
        let mut renewed = read();
        assert!(renewed.verified(Some(&new)) && renewed.stopped.is_some());
        assert!(!read().verified(Some(&[5; 32])));
        finish(prepared).unwrap();
        assert!(read().verified(Some(&new)) && !read().verified(Some(&old)));
        assert!(read().next_seal.is_none());
    }
}
