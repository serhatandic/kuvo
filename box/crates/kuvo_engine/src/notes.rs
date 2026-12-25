//! COMPAT(2027-03-11): Serialize engine note changes with legacy writers on the same computer.
//! Goes when all supported peers, clients and rollback releases use the replacement.

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

use http::StatusCode;
use kuvo_server::Refusal;
use kuvo_store::locks::{OnBusy, StaleLock};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{Engine, start_session::Permission, turns::Turn};

const NOTE_STALE: Duration = Duration::from_secs(65);

pub(crate) struct NoteTurn {
    // Release the compatible lock before handing off the resident's turn.
    _lock: Option<StaleLock>,
    _turn: Turn,
}

#[derive(Default)]
pub struct NoteEdits {
    /// Keys owned by this writer, with None to remove one.
    pub kuvo: BTreeMap<String, Option<Value>>,
    pub top: BTreeMap<String, Option<Value>>,
    pub permissions: Option<Vec<Permission>>,
}

impl NoteEdits {
    pub(crate) fn change(self, metadata: &mut Map<String, Value>) -> Option<Value> {
        let before = metadata.clone();
        for (key, value) in self.top {
            replace(metadata, key, value);
        }
        if !self.kuvo.is_empty() {
            let own = metadata.entry("kuvo").or_insert_with(|| json!({}));
            if !own.is_object() {
                *own = json!({});
            }
            let own = own.as_object_mut().expect("Kuvo's notes are an object");
            for (key, value) in self.kuvo {
                replace(own, key, value);
            }
        }
        let changed = *metadata != before;
        (changed || self.permissions.is_some()).then(|| {
            let mut patch = json!({});
            if changed {
                patch["metadata"] = json!(metadata);
            }
            if let Some(permissions) = self.permissions {
                patch["permissions"] = json!(permissions);
            }
            patch
        })
    }
}

fn replace(map: &mut Map<String, Value>, key: String, value: Option<Value>) {
    if let Some(value) = value {
        map.insert(key, value);
    } else {
        map.remove(&key);
    }
}

impl Engine {
    /// Kuvo's notes on a conversation changed wherever it's kept: with the coding agents, else on
    /// the engine. False when nothing changed.
    pub(crate) async fn edit_notes(&self, session: &str, edits: NoteEdits) -> Result<bool, Refusal> {
        let gone = || Refusal::new(StatusCode::NOT_FOUND, "That conversation isn't here.");
        let _turn = self.note_turn(session).await;
        let _write = crate::session_move::admit(self, session, None).await?;
        let (source, header) = self.agent_session(session).await?.ok_or_else(gone)?;
        let mut metadata = header
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let Some(mut patch) = edits.change(&mut metadata) else {
            return Ok(false);
        };
        let patch = crate::AgentSessionPatch {
            title: None,
            permissions: patch.get_mut("permissions").map(Value::take),
            metadata: patch
                .get_mut("metadata")
                .and_then(|metadata| metadata.as_object_mut().map(std::mem::take)),
        };
        let saved = source
            .update(session, patch)
            .await
            .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
        saved.map(|_| true).ok_or_else(gone)
    }

    /// The group chat the conversation was made for is gone: it's listed as any other from now on.
    pub async fn outlives_group_chat(&self, session: &str) -> Result<(), Refusal> {
        let made = self.agent_session(session).await?
            .is_some_and(|(_, header)| header.get("metadata").is_some_and(|notes| notes["kuvo"]["groupChatAdmission"].is_string()));
        if made {
            let gone = BTreeMap::from([("groupChatGone".to_owned(), Some(json!(true)))]);
            self.edit_notes(session, NoteEdits { kuvo: gone, ..Default::default() }).await?;
        }
        Ok(())
    }

    pub(crate) async fn note_turn(&self, session: &str) -> NoteTurn {
        let turn = self.turn(session).await;
        let run = self.home.join("run");
        // (The TypeScript box's `run/work/.notes.lock` isn't waited on: that box is retired, and
        // never runs beside this one. One it left behind would only hold every change up.)
        let digest = hex::encode(Sha256::digest(session.as_bytes()));
        let path = run.join("notes").join(format!("{}.lock", &digest[..32]));
        let lock = tokio::task::spawn_blocking(move || {
            StaleLock::acquire(&path, NOTE_STALE, NOTE_STALE, OnBusy::Proceed)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        NoteTurn {
            _lock: lock,
            _turn: turn,
        }
    }
}

pub(crate) fn clear_stale(home: &Path) {
    clear_stale_judging(home, |folder| stale(folder, NOTE_STALE));
}

fn clear_stale_judging(home: &Path, is_stale: impl Fn(&fs::Metadata) -> bool) {
    let Ok(locks) = fs::read_dir(home.join("run/notes")) else {
        return;
    };
    for entry in locks.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "lock")
            && entry
                .metadata()
                .is_ok_and(|metadata| metadata.is_dir() && is_stale(&metadata))
        {
            let _ = kuvo_os::files::remove_dir_if(&path, |folder| {
                folder.is_dir() && is_stale(folder)
            });
        }
    }
}

fn stale(metadata: &fs::Metadata, after: Duration) -> bool {
    metadata
        .modified()
        .ok()
        // Compare the note modification time at its native precision.
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age > after)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::Engine;

    /// A fresh lock the retired TypeScript writer left behind (as its crash would) no longer holds
    /// a change to a conversation's notes up: it once waited 30 seconds on it, polling.
    #[tokio::test(start_paused = true)]
    async fn a_lock_the_retired_typescript_writer_left_doesnt_hold_a_note_change_up() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("run/work/.notes.lock")).unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let began = tokio::time::Instant::now();
        let _turn = engine.note_turn("ses_noted").await;
        assert!(began.elapsed() < Duration::from_secs(1), "waited {:?}", began.elapsed());
    }

    /// The sweep judges an old note lock stale, another box takes it over before it's removed:
    /// the sweep removes only the folder it judged, leaving the new holder's lock.
    #[test]
    fn the_sweep_leaves_a_note_lock_made_after_the_one_it_judged() {
        use super::clear_stale_judging;
        let home = tempfile::tempdir().unwrap();
        let notes = home.path().join("run/notes");
        std::fs::create_dir_all(&notes).unwrap();
        let lock = notes.join("abc.lock");
        std::fs::create_dir(&lock).unwrap();
        let judged = notes.join("abc.old");
        let calls = std::cell::Cell::new(0);
        clear_stale_judging(home.path(), |_| {
            let call = calls.get();
            calls.set(call + 1);
            if call == 0 {
                std::fs::rename(&lock, &judged).unwrap();
                std::fs::create_dir(&lock).unwrap();
                return true;
            }
            false
        });
        assert!(lock.is_dir(), "the new holder's lock was removed");
        assert_eq!(calls.get(), 2, "the lock to remove wasn't judged again");
    }
}
