//! Changes to what Kuvo keeps in a conversation's metadata.

use std::collections::BTreeMap;

use http::StatusCode;
use kuvo_server::Refusal;
use serde_json::{Map, Value, json};

use crate::{Engine, start_session::Permission, turns::Turn};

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

    /// Compare under the same lock as a rename. The very first listed header
    /// must already have its title, including when the delivery is replayed.
    pub async fn outlives_group_chat(
        &self,
        session: &str,
        group_chat: &kuvo_protocol::group_chats::GroupChatRef,
        names: Option<&kuvo_protocol::group_chats::PartingTitle>,
    ) -> Result<(), Refusal> {
        let _turn = self.note_turn(session).await;
        let _write = crate::session_move::admit(self, session, None).await?;
        let Some((source, mut header)) = self.agent_session(session).await? else { return Ok(()) };
        let Some(Value::Object(mut metadata)) = header.remove("metadata") else { return Ok(()) };
        let Some(notes) = metadata.get_mut("kuvo").and_then(Value::as_object_mut) else { return Ok(()) };
        if !notes.get("groupChatAdmission").is_some_and(Value::is_string)
            || notes.get("groupChatGone") == Some(&Value::Bool(true))
            || notes.get("groupChatOrigin").is_some_and(|origin| origin != &json!(group_chat))
        {
            return Ok(());
        }
        let title = names
            .filter(|names| header.get("title").and_then(Value::as_str) == Some(names.member.as_str()))
            .map(|names| format!("{} · {}", names.member, names.chat));
        notes.remove("groupChatOrigin");
        notes.insert("groupChatGone".into(), true.into());
        source.update(session, crate::AgentSessionPatch { title, metadata: Some(metadata), permissions: None })
            .await
            .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
        Ok(())
    }

    /// Changes to one conversation's notes wait for each other here: only the resident makes them,
    /// one resident per computer.
    pub(crate) async fn note_turn(&self, session: &str) -> Turn {
        self.turn(session).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::Engine;

    /// A lock a killed box left on a conversation's notes no longer holds a change to them up: it
    /// was once waited on for 65 seconds.
    #[tokio::test]
    async fn a_lock_a_killed_box_left_doesnt_hold_a_note_change_up() {
        use sha2::{Digest, Sha256};
        let home = tempfile::tempdir().unwrap();
        let name = hex::encode(Sha256::digest(b"ses_noted"));
        std::fs::create_dir_all(home.path().join("run/notes").join(format!("{}.lock", &name[..32]))).unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), engine.note_turn("ses_noted")).await.expect("waited on it");
        assert!(!home.path().join("run/notes").exists());
    }
}
