//! Immutable, turn-scoped answers. The holder/native server is the authority
//! on whether it still needs one. Reading a reply is not proof of delivery:
//! never consume it on read or on resident handover. These files live with
//! the conversation, separate from the disposable handover and ask times.

use super::{Ask, AskKey, Reply};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    format_version: u32,
    reply: Reply,
    /// A denial's words for the agent, additive beside the v1 reply so older readers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permission_message: Option<String>,
}

impl Saved {
    fn of(reply: &Reply) -> Self {
        Self {
            format_version: VERSION,
            reply: reply.clone(),
            permission_message: match reply {
                Reply::Permission(permission) => permission.message.clone(),
                Reply::Question(_) => None,
            },
        }
    }

    fn into_reply(mut self) -> Reply {
        if let Reply::Permission(permission) = &mut self.reply {
            permission.message = self.permission_message.take();
        }
        self.reply
    }
}

fn location(sessions: &Path, key: &AskKey, question: bool) -> io::Result<(PathBuf, PathBuf)> {
    if !crate::session_store::valid_id(&key.session) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid ask session.",
        ));
    }
    let folder = sessions.join(&key.session);
    let name = hex::encode(Sha256::digest(key.client_id(question)));
    let record = folder.join("ask-replies").join(format!("{name}.json"));
    Ok((folder, record))
}

// No v1 permission reply represents a cancellation. An older reader
// treats this as unknown and cannot overwrite it with a decision.
const WITHDRAWN: &[u8] = br#"{"formatVersion":2,"withdrawn":true}"#;

enum Record {
    Answer(Reply),
    Withdrawn,
}

fn load(path: &Path) -> io::Result<Option<Record>> {
    // Decode the envelope before the reply so an unknown version cannot
    // be mistaken for a missing answer or overwritten by an older reader.
    let Some(value) = files::read_json::<serde_json::Value>(path)? else {
        return Ok(None);
    };
    if value == serde_json::json!({"formatVersion": 2, "withdrawn": true}) {
        return Ok(Some(Record::Withdrawn));
    }
    if value["formatVersion"].as_u64() != Some(VERSION.into()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Unsupported ask answer record {}; its bytes were kept.",
                path.display()
            ),
        ));
    }
    let saved: Saved = serde_json::from_value(value)?;
    Ok(Some(Record::Answer(saved.into_reply())))
}

pub(super) async fn read(
    sessions: Option<&Path>,
    key: &AskKey,
    ask: &Ask,
    posted_to: Option<&str>,
) -> io::Result<Option<Reply>> {
    let Some(sessions) = sessions else {
        return Ok(None);
    };
    let question = matches!(ask, Ask::Question(_));
    let (_, path) = location(sessions, key, question)?;
    let reply = tokio::task::spawn_blocking(move || {
        let reply = match load(&path)? {
            None => None,
            Some(Record::Answer(reply)) => Some(reply),
            Some(Record::Withdrawn) => return Err(io::Error::new(io::ErrorKind::Interrupted, "Request withdrawn.")),
        };
        if reply
            .as_ref()
            .is_some_and(|reply| matches!(reply, Reply::Question(_)) != question)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Saved answer has the wrong kind.",
            ));
        }
        Ok(reply)
    })
    .await??;
    if reply.is_none()
        && question
        && (posted_to.is_some() || key.answer_message().is_some())
    {
        let message = key.posted_message();
        let target = posted_to.unwrap_or(&key.session);
        // The message line is committed first, in the old-readable agent
        // record. A crash between that commit and the reply marker must not
        // publish an unanswered card again.
        let store = crate::session_store::SessionStore::new(sessions.to_owned());
        if let Some(input) = store
            .line(target)
            .await?
            .and_then(|line| line.into_iter().find(|input| input.id == message))
            // (Held for a subagent that hasn't taken it: its card stands.)
            .filter(|input| target == key.session
                || input.steer_receipt.as_ref().is_none_or(|receipt| receipt.taken))
        {
            let dismissed = input
                .card_answer
                .is_some_and(|kind| kind != crate::session::CardAnswer::Submitted);
            return Ok(Some(Reply::Question(crate::session::Answer::Queued {
                message,
                dismissed,
            })));
        }
        if store.has_message(target, &message).await? {
            return Ok(Some(Reply::Question(crate::session::Answer::Queued {
                message,
                dismissed: false,
            })));
        }
    }
    Ok(reply)
}

/// Validate while the owner's pending ask is still locked to this reply.
/// Masked answers go directly to the waiting adapter. A restart can ask
/// again, and there are no private replay bytes for backups to collect.
pub(super) async fn prepare(
    sessions: Option<&Path>,
    key: &AskKey,
    ask: &Ask,
    reply: &mut Reply,
) -> io::Result<bool> {
    if let (Ask::Question(question), Reply::Question(crate::session::Answer::Submitted(values))) =
        (ask, &mut *reply)
    {
        if question
            .metadata
            .get("kind")
            .is_some_and(|kind| kind == "mcp-elicitation")
        {
            let request =
                kuvo_protocol::elicitation::Elicitation::from_metadata(&question.metadata)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "This request can only be dismissed.",
                        )
                    })?;
            request
                .validate_native(values)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        }
        if question.fields.iter().any(|field| {
            matches!(&field.kind,
            crate::session::FieldKind::String { format: Some(format), .. } if format == "password")
        }) {
            return Ok(false);
        }
    }
    let bytes = serde_json::to_vec(&Saved::of(reply))?;
    keep(sessions, key, matches!(reply, Reply::Question(_)), bytes).await?;
    Ok(sessions.is_some())
}

pub(super) async fn withdraw_permission(sessions: Option<&Path>, key: &AskKey) -> io::Result<()> {
    keep(sessions, key, false, WITHDRAWN.to_vec()).await
}

async fn keep(sessions: Option<&Path>, key: &AskKey, question: bool, bytes: Vec<u8>) -> io::Result<()> {
    let Some(sessions) = sessions else {
        return Ok(());
    };
    let (folder, path) = location(sessions, key, question)?;
    let session = key.session.clone();
    tokio::task::spawn_blocking(move || {
        let lock = folder.with_file_name(format!(".{session}.lock"));
        let _guard = crate::session_store::lock_conversation(&lock, &folder)?;
        if !folder.join("session.json").is_file() {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        // The first accepted answer wins. No writer, including a rollback,
        // may replace a record it does not understand.
        let _ = load(&path)?;
        match files::write_new(&path, &bytes) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                // A previous publish may have failed while sealing the directory.
                // Only a byte-identical record can be confirmed on retry.
                if files::read(&path)?.as_deref() != Some(bytes.as_slice()) {
                    return Err(error);
                }
                files::sync_parent(&path)
            }
            outcome => outcome,
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Decision, PermissionReply};

    #[test]
    fn a_permission_reason_is_stored_beside_the_v1_decision() {
        let reply = Reply::Permission(PermissionReply::denied(Some("Lead: Not now.".into())));
        let written = serde_json::to_value(Saved::of(&reply)).unwrap();
        assert_eq!(written["formatVersion"], 1);
        assert_eq!(written["reply"], serde_json::json!({"permission": "reject"}));
        assert_eq!(written["permissionMessage"], "Lead: Not now.");
        let restored: Saved = serde_json::from_value(written).unwrap();
        assert!(matches!(restored.into_reply(),
            Reply::Permission(reply) if reply == PermissionReply::denied(Some("Lead: Not now.".into()))));

        // An older reply file had only the v1 decision and still reads with no words.
        let old: Saved = serde_json::from_value(serde_json::json!({
            "formatVersion": 1,
            "reply": {"permission": "reject"},
        }))
        .unwrap();
        assert!(matches!(old.into_reply(),
            Reply::Permission(reply) if reply == PermissionReply::new(Decision::Reject)));
    }
}
