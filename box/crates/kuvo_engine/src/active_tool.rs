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

/// The native MCP relay's identity, carried only by the in-process dispatcher.
#[derive(Clone)]
pub struct QueueToolOrigin {
    pub session: String,
    /// False for the shared OpenCode server key, where only a matching call
    /// in the engine-reported session can establish identity.
    pub session_bound: bool,
}

pub struct ActiveTool {
    /// The transcript row and tool block that made this call.
    pub call: Option<(String, String)>,
    pub root: String,
    /// The actual conversation containing the matching call (possibly a native child).
    pub session: String,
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
        self.active_tool_matching(session, name, Some(input)).await
    }

    /// A trusted in-process tool already knows which invocation it is serving.
    /// The live transcript still has to name exactly one matching running tool.
    pub async fn active_tool_named(&self, session: &str, name: &str) -> Option<ActiveTool> {
        self.active_tool_matching(session, name, None).await
    }

    async fn active_tool_matching(&self, session: &str, name: &str, input: Option<&Value>) -> Option<ActiveTool> {
        if !session_id(session) {
            return None;
        }
        let source = self.agent_source()?;
        let record = Value::Object(source.session(session).await.ok()??);
        if !source.running_changes()?.borrow().contains(session) {
            return None;
        }
        let current = native_root(source.as_ref(), record).await?;
        self.match_active_tool(source.as_ref(), session, current, name, input, None)
            .await
    }

    /// A native child uses the parent's MCP key. Accept only an exact live
    /// transcript call of that parent or one of its resident-recorded children.
    /// A body naming a parent is not proof of that relationship.
    pub async fn queue_active_tool(
        &self,
        session: &str,
        name: &str,
        input: &Value,
        origin: Option<&QueueToolOrigin>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<ActiveTool> {
        if !session_id(session) || origin.is_some_and(|origin| origin.session != session) {
            return None;
        }
        if origin.is_none() {
            return self.queue_active_tool_now(session, name, input, origin, None).await;
        }
        let source = self.agent_source()?;
        // Subscribe before reading, so neither a new child becoming active
        // nor its first tool block being saved can be missed.
        let changes = source.message_changes();
        let running = source.running_changes();
        if let Some(caller) = self.queue_active_tool_now(session, name, input, origin, None).await {
            return Some(caller);
        }
        let (Some(mut changes), Some(mut running)) = (changes, running) else {
            return None;
        };
        // The MCP request can arrive before the native event. Give its
        // projection a short bounded chance to catch up, never accepting
        // solely because the request claims an identity.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return None,
                    changed = changes.changed() => changed.ok()?,
                    changed = running.changed() => changed.ok()?,
                    // A transient read failure or a write by a recovering holder
                    // need not produce another local watch notification.
                    () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {},
                }
                if let Some(caller) = self.queue_active_tool_now(session, name, input, origin, None).await {
                    return Some(caller);
                }
            }
        }).await.ok().flatten()
    }

    /// Recheck the verified block after an approval without waiting for a
    /// different invocation to appear.
    pub async fn queue_tool_still_active(
        &self,
        session: &str,
        name: &str,
        input: &Value,
        origin: Option<&QueueToolOrigin>,
        caller: &ActiveTool,
    ) -> bool {
        self.queue_active_tool_now(session, name, input, origin, Some(caller)).await
            .is_some_and(|current| current.root == caller.root
                && current.session == caller.session && current.call == caller.call)
    }

    async fn queue_active_tool_now(
        &self,
        session: &str,
        name: &str,
        input: &Value,
        origin: Option<&QueueToolOrigin>,
        pinned: Option<&ActiveTool>,
    ) -> Option<ActiveTool> {
        if !session_id(session) || origin.is_some_and(|origin| origin.session != session) {
            return None;
        }
        let source = self.agent_source()?;
        let running = source.running_changes()?.borrow().clone();
        if !running.contains(session) {
            return None;
        }
        let record = Value::Object(source.session(session).await.ok()??);
        if origin.is_some_and(|origin| !origin.session_bound)
            && !source.is_engine_tool_session(&record)
        {
            return None;
        }
        let root = native_root(source.as_ref(), record).await?;
        let root_id = root["id"].as_str()?.to_owned();
        if !running.contains(&root_id) || pinned.is_some_and(|caller| caller.root != root_id) {
            return None;
        }
        // The shared engine key is not a per-conversation credential. Never
        // use it to search descendants of an id supplied in MCP metadata.
        if pinned.is_none_or(|caller| caller.session == session) {
            if let Some(caller) = self
                .match_active_tool(source.as_ref(), session, root.clone(), name, Some(input), pinned)
                .await
            {
                return Some(caller);
            }
        }
        if !origin.is_some_and(|origin| origin.session_bound) || root_id != session {
            return None;
        }
        for child in running.iter().filter(|id| {
            id.as_str() != session && pinned.is_none_or(|caller| caller.session == id.as_str())
        }) {
            let Some(record) = source.session(child).await.ok().flatten() else {
                continue;
            };
            let record = Value::Object(record);
            if record["metadata"]["kuvoSubagent"] != true || record["parentID"].as_str().is_none() {
                continue;
            }
            let Some(parent) = native_root(source.as_ref(), record).await else {
                continue;
            };
            if parent["id"] != root_id {
                continue;
            }
            if let Some(caller) = self
                .match_active_tool(source.as_ref(), child, root.clone(), name, Some(input), pinned)
                .await
            {
                return Some(caller);
            }
        }
        None
    }

    pub async fn approve_queue_tool(
        &self,
        caller: &ActiveTool,
        name: &str,
        writing: bool,
        operation: Option<&str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        let Some(source) = self.agent_source() else {
            return Ok(false);
        };
        // A forwarder retries the same operation after a resident update.
        // Its pending permission must retain the same identity too.
        let call = caller.call.as_ref().filter(|_| caller.root == caller.session).map(|(_, block)| block.as_str());
        source
            .approve_queue_tool(&caller.root, &caller.session, name, writing, call, operation, cancel)
            .await
    }

    /// One of Kuvo's tools run through call_tool by the step `caller`: asked about in
    /// the root conversation as a direct call to it would be, and shown on that step when it's
    /// the root's own.
    pub async fn approve_own_tool(
        &self,
        caller: &ActiveTool,
        name: &str,
        operation: Option<&str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        let Some(source) = self.agent_source() else {
            return Ok(false);
        };
        let call = caller.call.as_ref().filter(|_| caller.root == caller.session).map(|(_, block)| block.as_str());
        source
            .approve_own_tool(&caller.root, &caller.session, name, call, operation, cancel)
            .await
    }

    async fn match_active_tool(
        &self,
        source: &dyn crate::AgentSessionSource,
        session: &str,
        current: Value,
        name: &str,
        input: Option<&Value>,
        pinned: Option<&ActiveTool>,
    ) -> Option<ActiveTool> {
        let empty = serde_json::json!({});
        let expected = input.map(kuvo_wire::json::canonical);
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
                && expected.as_ref().is_none_or(|expected|
                    kuvo_wire::json::canonical(block["state"].get("input").unwrap_or(&empty)) == *expected)
        };
        // Parallel calls can remain running across arbitrarily many assistant
        // steps. Read the current turn, not just the latest six rows. Stop at
        // the last idle marker so stale calls from earlier turns cannot match.
        const PAGE: u32 = 64;
        let mut rows = source.recent(session, PAGE).await.ok()?;
        let mut matched = false;
        let mut call = None;
        'pages: loop {
            for row in &rows {
                if row["type"] == "idle" {
                    break 'pages;
                }
                for block in row["content"].as_array().into_iter().flatten().filter(|block| matches(block)) {
                    let identity = row["id"].as_str().zip(block["id"].as_str())
                        .map(|(row, block)| (row.to_owned(), block.to_owned()));
                    // Recheck the original block, not whichever identical
                    // invocation happens to be first after approval.
                    if pinned.and_then(|caller| caller.call.as_ref()).is_some_and(|pinned| identity.as_ref() != Some(pinned)) {
                        continue;
                    }
                    call = if matched { None } else { identity };
                    matched = true;
                    if pinned.is_some_and(|caller| caller.call.is_some()) {
                        break 'pages;
                    }
                }
            }
            if rows.len() < PAGE as usize {
                break;
            }
            let before = rows.last()?["id"].as_str()?.to_owned();
            rows = source.before(session, &before, PAGE).await.ok()??;
        }
        if !matched || !source.running_changes()?.borrow().contains(session) {
            return None;
        }
        let seat = crate::old_seat::note(&current["metadata"]);
        let group = seat.and_then(crate::old_seat::group).map(str::to_owned);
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
            session: session.to_owned(),
            name,
            group,
            seat: seat.is_some(),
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
        let seat = crate::old_seat::is(&root);
        Ok(Some((id, title, seat)))
    }
}

async fn native_root(source: &dyn crate::AgentSessionSource, mut record: Value) -> Option<Value> {
    let mut visited = std::collections::BTreeSet::new();
    loop {
        let id = record["id"].as_str().filter(|id| session_id(id))?;
        if !visited.insert(id.to_owned()) {
            return None;
        }
        let Some(parent) = above(&record) else {
            return Some(record);
        };
        record = Value::Object(source.session(parent).await.ok()??);
    }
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
