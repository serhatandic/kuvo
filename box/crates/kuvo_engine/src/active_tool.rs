//! Verify an agent tool invocation against the conversation's current transcript.

use crate::Engine;
use serde_json::Value;
use std::{io, path::PathBuf};

/// A session identity as it was at the time of a successful tool call.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StartedSession {
    pub session: String,
    pub title: String,
    pub computer: StartedComputer,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StartedComputer {
    pub id: String,
    pub name: String,
}

pub struct ActiveTool {
    /// The transcript row and tool block that made this call.
    pub call: Option<(String, String)>,
    pub root: String,
    pub name: Option<String>,
    pub group: Option<String>,
    pub seat: bool,
    pub directory: Option<PathBuf>,
}

impl Engine {
    /// Look up the caller after matching the tool's own running or pending transcript block.
    pub async fn active_tool(
        &self,
        session: &str,
        name: &str,
        input: &Value,
    ) -> Option<ActiveTool> {
        if !session_id(session) {
            return None;
        }
        let source = self.agent_source()?;
        let record = Value::Object(source.session(session).await.ok()??);
        if !source.running_changes()?.borrow().contains(session) {
            return None;
        }
        let found = source.recent(session, 6).await.ok()?;
        let current = native_root(source.as_ref(), record).await?;
        let empty = serde_json::json!({});
        let expected = kuvo_wire::json::canonical(input);
        let matches = |block: &Value| {
            block["type"] == "tool"
                && block["name"].as_str().is_some_and(|given| {
                    given == name
                        || given
                            .strip_suffix(name)
                            .is_some_and(|outer| outer.ends_with('_'))
                })
                && matches!(
                    block["state"]["status"].as_str(),
                    Some("running" | "pending")
                )
                && kuvo_wire::json::canonical(block["state"].get("input").unwrap_or(&empty))
                    == expected
        };
        let mut matching = found.iter().flat_map(|row| {
            row["content"].as_array().into_iter().flatten()
                .filter(|block| matches(block)).map(move |block| (row, block))
        });
        let (row, block) = matching.next()?;
        let call = if matching.next().is_none() {
            row["id"].as_str().zip(block["id"].as_str())
                .map(|(row, block)| (row.to_owned(), block.to_owned()))
        } else {
            None
        };
        let seat = current.pointer("/metadata/kuvo/seat");
        let group = seat
            .and_then(|seat| seat["group"].as_str())
            .filter(|group| !group.is_empty())
            .map(str::to_owned);
        let root = current["id"]
            .as_str()
            .filter(|id| session_id(id))
            .unwrap_or(session)
            .into();
        let name = current["title"].as_str().map(str::to_owned);
        let directory = current["location"]["directory"]
            .as_str()
            .or_else(|| current["directory"].as_str())
            .map(PathBuf::from);
        Some(ActiveTool {
            call,
            root,
            name,
            group,
            seat: seat.is_some() || above(&current).is_some(),
            directory,
        })
    }

    /// A native agent may not project its tool block until after the call returns.
    /// Keep the exact answer against its arguments and successful result in that
    /// conversation, so a later read need not guess which session a name meant.
    pub async fn remember_late_answer(
        &self, session: &str, input: &Value, text: &str, identity: &Value,
    ) -> Result<(), kuvo_server::Refusal> {
        let Some(engine) = self.bot_engine() else { return Ok(()); };
        let _turn = self.note_turn(session).await;
        let _write = crate::session_move::admit(self, session, None).await?;
        let key = answer_key(input, text);
        engine.rewrite(session, |header| {
            let mut kept = header["metadata"]["kuvo"]["lateAnswers"].as_object().cloned().unwrap_or_default();
            kept.shift_remove(&key);
            kept.insert(key, identity.clone());
            // Only calls whose native block wasn't yet available use this recovery.
            while kept.len() > 100 {
                let Some(oldest) = kept.keys().next().cloned() else { break; };
                kept.shift_remove(&oldest);
            }
            Some(crate::NoteEdits {
                kuvo: [("lateAnswers".into(), Some(Value::Object(kept)))].into(),
                ..Default::default()
            })
        }).await
    }

    /// Some native agents emit the transcript block only after the tool result.
    /// Keep the box's result and a digest of its exact reply so a call with
    /// the same input does not borrow the result of a different invocation.
    pub async fn remember_late_send(
        &self, session: &str, input: &Value, text: &str, result: &crate::SendResult,
    ) -> Result<(), kuvo_server::Refusal> {
        let Some(engine) = self.bot_engine() else { return Ok(()); };
        let _turn = self.note_turn(session).await;
        let _write = crate::session_move::admit(self, session, None).await?;
        let key = answer_key(input, text.trim());
        engine.rewrite(session, |header| {
            let mut kept = header["metadata"]["kuvo"]["lateSends"].as_object().cloned().unwrap_or_default();
            kept.shift_remove(&key);
            kept.insert(key, serde_json::json!({
                "input": answer_key(input, ""), "replyBytes": text.trim().len(), "result": result,
            }));
            while kept.len() > 100 {
                let Some(oldest) = kept.keys().next().cloned() else { break; };
                kept.shift_remove(&oldest);
            }
            Some(crate::NoteEdits {
                kuvo: [("lateSends".into(), Some(Value::Object(kept)))].into(),
                ..Default::default()
            })
        }).await
    }

    /// Resolve a handoff recipient in the local session catalog.
    pub async fn tool_session_owner(
        &self,
        session: &str,
    ) -> io::Result<Option<(String, String, bool)>> {
        if !session_id(session) {
            return Ok(None);
        }
        let Some(source) = self.agent_source() else {
            return Ok(None);
        };
        let Some(record) = source.session(session).await? else {
            return Ok(None);
        };
        let root = native_root(source.as_ref(), Value::Object(record))
            .await
            .ok_or_else(|| io::Error::other("The conversation's parent is unavailable."))?;
        let id = root["id"]
            .as_str()
            .filter(|id| session_id(id))
            .unwrap_or(session)
            .to_owned();
        let title = root["title"]
            .as_str()
            .filter(|title| !title.is_empty())
            .unwrap_or("that session")
            .to_owned();
        let seat = root.pointer("/metadata/kuvo/seat").is_some();
        Ok(Some((id, title, seat)))
    }
}

async fn native_root(source: &dyn crate::AgentSessionSource, mut record: Value) -> Option<Value> {
    for _ in 0..5 {
        let Some(parent) = above(&record) else {
            break;
        };
        record = Value::Object(source.session(parent).await.ok()??);
    }
    Some(record)
}

fn session_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn above(record: &Value) -> Option<&str> {
    record["parentID"]
        .as_str()
        .or_else(|| record["metadata"]["kuvo"]["engineFor"].as_str())
        .filter(|value| session_id(value))
}

pub(crate) fn answer_key(input: &Value, text: &str) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(&serde_json::json!([input, text])))
}
