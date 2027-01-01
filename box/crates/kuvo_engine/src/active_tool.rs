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
    /// What was answered, in words, where the call gave it as JSON (`answer_ask`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AnswerWords>,
}

/// An answer to one or several questions as people read it: in one line, and whole, each question
/// with its answer.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AnswerWords {
    pub line: String,
    pub words: String,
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

/// Whose approval a tool call needs.
#[derive(Clone, Copy)]
pub enum ToolApproval {
    /// One of Kuvo's own tools, weighed as a direct call to it is.
    Own,
    Queue { writing: bool },
}

/// What came of a tool call that needs its conversation's approval.
pub enum ToolApproved {
    /// It's this step's, which still runs.
    Yes(ActiveTool),
    Denied,
    /// No step of the conversation is running this call.
    NotRunning,
}

/// How long a call that arrived before its step may wait for the transcript to have it.
const CATCH_UP: std::time::Duration = std::time::Duration::from_secs(10);

fn manages_asks(name: &str) -> bool {
    matches!(name, "my_asks" | "vault_withdraw")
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

    /// As [`Self::active_tool`], for a call that can't go on without its step: it may arrive just
    /// before the transcript has that.
    pub async fn active_tool_soon(
        &self,
        session: &str,
        name: &str,
        input: &Value,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<ActiveTool> {
        self.caught_up(cancel, || async {
            // (The same call twice: one of them has ended, which the transcript doesn't have yet.)
            self.active_tool(session, name, input).await.filter(|active| active.call.is_some())
        }).await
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
        let unique = manages_asks(name);
        let look = || self.queue_active_tool_now(session, name, input, origin, None, unique);
        let caller = if origin.is_none() { look().await } else { self.caught_up(cancel, look).await };
        // Ambiguity is final for this call. Waiting until one of the two
        // callers finishes could hand its request to the other one.
        caller.filter(|caller| !unique || caller.call.is_some())
    }

    /// Attribute a new card on a conversation-bound connection. A provider
    /// that hasn't identified the step can leave it with the parent alone.
    pub async fn ask_author(&self, session: &str, name: &str, input: &Value) -> Option<String> {
        let origin = QueueToolOrigin { session: session.to_owned(), session_bound: true };
        self.queue_active_tool_now(session, name, input, Some(&origin), None, true)
            .await.filter(|caller| caller.call.is_some()).map(|caller| caller.session)
    }

    /// What `look` finds, now or as soon as the transcript has it.
    async fn caught_up<F: Future<Output = Option<ActiveTool>>>(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
        look: impl Fn() -> F,
    ) -> Option<ActiveTool> {
        let source = self.agent_source()?;
        // Subscribe before reading, so neither a new child becoming active
        // nor its first tool block being saved can be missed.
        let changes = source.message_changes();
        let running = source.running_changes();
        if let Some(caller) = look().await {
            return Some(caller);
        }
        let (Some(mut changes), Some(mut running)) = (changes, running) else {
            return None;
        };
        // The MCP request can arrive before the native event. Give its
        // projection a short bounded chance to catch up, never accepting
        // solely because the request claims an identity.
        tokio::time::timeout(CATCH_UP, async {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return None,
                    changed = changes.changed() => changed.ok()?,
                    changed = running.changed() => changed.ok()?,
                    // A transient read failure or a write by a recovering holder
                    // need not produce another local watch notification.
                    () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {},
                }
                if let Some(caller) = look().await {
                    return Some(caller);
                }
            }
        }).await.ok().flatten()
    }

    /// The step a call of `name` belongs to, once its conversation allows it and while it still runs.
    /// A call doesn't say its step, and the transcript may be behind it: an identical step
    /// before it can still read as running, and end while it's approved. The call is then the
    /// next one's, which is found and approved for itself. Only while the transcript may be
    /// catching up: a step that ends later took its call with it.
    pub async fn approved_tool(
        &self,
        session: &str,
        name: &str,
        input: &Value,
        origin: Option<&QueueToolOrigin>,
        approval: ToolApproval,
        operation: Option<&str>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> io::Result<ToolApproved> {
        let arrived = tokio::time::Instant::now();
        loop {
            let Some(caller) = self.queue_active_tool(session, name, input, origin, cancel).await else {
                if !cancel.is_cancelled() {
                    self.log_unmatched(session, name).await;
                }
                return Ok(ToolApproved::NotRunning);
            };
            let approved = match approval {
                ToolApproval::Own => self.approve_own_tool(&caller, name, operation, cancel.clone()).await?,
                // COMPAT(2027-03-11): A native relay call has its approval here; a legacy direct
                // call naming the child must also use its parent's approval.
                // A legacy direct root call retains its existing vendor approval path.
                // Goes when all supported peers, clients and rollback releases use the replacement.
                ToolApproval::Queue { .. } if origin.is_none() && caller.root == session => return Ok(ToolApproved::Yes(caller)),
                ToolApproval::Queue { writing } => self.approve_queue_tool(&caller, name, writing, operation, cancel.clone()).await?,
            };
            if !approved {
                return Ok(ToolApproved::Denied);
            }
            if self.queue_tool_still_active(session, name, input, origin, &caller).await {
                return Ok(ToolApproved::Yes(caller));
            }
            if manages_asks(name) || cancel.is_cancelled() || arrived.elapsed() >= CATCH_UP {
                return Ok(ToolApproved::NotRunning);
            }
        }
    }

    /// A call no step matched, with the names of the steps that were running: an agent that names
    /// Kuvo's tools another way shows here. Never what a step was given.
    async fn log_unmatched(&self, session: &str, name: &str) {
        let Some(source) = self.agent_source() else { return };
        let rows = source.recent(session, 64).await.unwrap_or_default();
        let steps = running_steps(&rows);
        let steps = if steps.is_empty() { "none".into() } else { steps.join(", ") };
        eprintln!("Kuvo refused {name}: no step of {session} matches it. Running steps: {steps}.");
    }

    /// Recheck the verified block after an approval without waiting for a
    /// different invocation to appear.
    async fn queue_tool_still_active(
        &self,
        session: &str,
        name: &str,
        input: &Value,
        origin: Option<&QueueToolOrigin>,
        caller: &ActiveTool,
    ) -> bool {
        let unique = manages_asks(name);
        self.queue_active_tool_now(session, name, input, origin, (!unique).then_some(caller), unique).await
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
        unique: bool,
    ) -> Option<ActiveTool> {
        if !session_id(session) || origin.is_some_and(|origin| origin.session != session) {
            return None;
        }
        let source = self.agent_source()?;
        let running = source.running_changes()?.borrow().clone();
        let bound = origin.is_some_and(|origin| origin.session_bound);
        if !running.contains(session) && !bound {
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
        let root_running = running.contains(&root_id);
        if pinned.is_some_and(|caller| caller.root != root_id) {
            return None;
        }
        let mut candidate = None;
        // The shared engine key is not a per-conversation credential. Never
        // use it to search descendants of an id supplied in MCP metadata.
        if root_running && running.contains(session) && pinned.is_none_or(|caller| caller.session == session) {
            if let Some(caller) = self
                .match_active_tool(source.as_ref(), session, root.clone(), name, Some(input), pinned)
                .await
            {
                if !unique || !bound || root_id != session {
                    return Some(caller);
                }
                candidate = Some(caller);
            }
        }
        if !bound || root_id != session {
            return None;
        }
        // An idle parent's session-bound key can name only an unambiguous live
        // child call. Never match an old block of the parent itself.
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
                if unique && candidate.is_some() {
                    return Some(ActiveTool { call: None, ..caller });
                }
                if root_running && !unique {
                    return Some(caller);
                }
                if !unique && (candidate.is_some() || caller.call.is_none()) {
                    return None;
                }
                candidate = Some(caller);
            }
        }
        candidate
    }

    async fn approve_queue_tool(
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
    async fn approve_own_tool(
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
                && block["name"].as_str().is_some_and(|given| kuvo_store::own_tools::calls(given, name))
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

/// The names of the turn's running steps (`rows` newest first), each once, at most a few.
fn running_steps(rows: &[Value]) -> Vec<String> {
    let mut names = Vec::new();
    for block in rows.iter().take_while(|row| row["type"] != "idle")
        .flat_map(|row| row["content"].as_array().into_iter().flatten())
        .filter(|block| block["type"] == "tool" && matches!(block["state"]["status"].as_str(), Some("running" | "pending")))
    {
        let name: String = block["name"].as_str().unwrap_or("(unnamed)").chars().filter(|c| !c.is_control()).take(80).collect();
        if !names.contains(&name) && names.len() < 8 {
            names.push(name);
        }
    }
    names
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

#[cfg(test)]
mod tests {
    use std::{collections::{BTreeMap, BTreeSet}, sync::{Arc, Mutex}};

    use serde_json::{Map, json};
    use tokio::sync::watch;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{AgentCall, AgentSessionRead, AgentSessionSource};

    const LEAD: &str = "ses_lead";
    const HELPER: &str = "ses_helper";
    const STRANGER: &str = "ses_stranger";

    /// A conversation, a subagent of its and one of another conversation's, all at work, with the
    /// steps a test gives them.
    struct AtWork {
        rows: Mutex<BTreeMap<String, Vec<Value>>>,
        running: watch::Sender<Arc<BTreeSet<String>>>,
        /// The step each approval was for.
        asked: Mutex<Vec<Option<String>>>,
        /// How many seconds an approval takes, and the lead's steps after it.
        approval: Mutex<(u64, &'static [&'static str])>,
    }

    impl AtWork {
        /// The lead's steps are `ids`, each running the same call.
        fn same_calls(&self, ids: &[&str]) {
            let calls: Vec<_> = ids
                .iter()
                .map(|id| json!({ "type": "tool", "id": id, "name": "kuvo_queue_show", "state": { "status": "running", "input": item() } }))
                .collect();
            self.rows.lock().unwrap().insert(LEAD.into(), vec![json!({ "type": "assistant", "id": "msg_step", "content": calls })]);
        }
    }

    impl AgentSessionSource for AtWork {
        fn approve_own_tool<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            call: Option<&'a str>,
            _: Option<&'a str>,
            _: CancellationToken,
        ) -> AgentCall<'a, bool> {
            Box::pin(async move {
                self.asked.lock().unwrap().push(call.map(str::to_owned));
                let (takes, after) = *self.approval.lock().unwrap();
                tokio::time::sleep(std::time::Duration::from_secs(takes)).await;
                self.same_calls(after);
                Ok(true)
            })
        }

        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
            let record = match id {
                HELPER | "ses_sibling" => json!({ "id": id, "parentID": LEAD, "metadata": { "kuvoSubagent": true } }),
                STRANGER => json!({ "id": id, "parentID": "ses_another", "metadata": { "kuvoSubagent": true } }),
                _ => json!({ "id": id, "title": "Lead" }),
            };
            Box::pin(async move { Ok(record.as_object().cloned()) })
        }

        fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
            Some(self.running.subscribe())
        }

        fn recent<'a>(&'a self, id: &'a str, _: u32) -> AgentCall<'a, Vec<Value>> {
            Box::pin(async move { Ok(self.rows.lock().unwrap().get(id).cloned().unwrap_or_default()) })
        }
    }

    struct Bench {
        agents: Arc<AtWork>,
        engine: Engine,
        _home: tempfile::TempDir,
    }

    impl Bench {
        fn new() -> Self {
            let running = [LEAD, HELPER, STRANGER, "ses_another"].map(str::to_owned).into();
            let agents = Arc::new(AtWork { rows: Mutex::default(), running: watch::Sender::new(Arc::new(running)), asked: Mutex::default(), approval: Mutex::default() });
            let home = tempfile::tempdir().unwrap();
            let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
            Self { agents, engine, _home: home }
        }

        /// `session`'s steps are now these running calls, named so, and no other conversation has any.
        fn runs(&self, session: &str, names: &[&str]) {
            let calls: Vec<_> = names
                .iter()
                .map(|name| json!({ "type": "tool", "id": format!("call_{name}"), "name": name, "state": { "status": "running", "input": item() } }))
                .collect();
            *self.agents.rows.lock().unwrap() = BTreeMap::from([(session.to_owned(), vec![json!({ "type": "assistant", "id": "msg_step", "content": calls })])]);
        }

        /// Kuvo's own queue_show, called with `input` over the lead's connection.
        async fn show(&self, input: &Value) -> Option<ActiveTool> {
            self.engine.queue_active_tool(LEAD, "queue_show", input, Some(&origin()), &CancellationToken::new()).await
        }
    }

    fn item() -> Value {
        json!({ "item": "#5" })
    }

    fn origin() -> QueueToolOrigin {
        QueueToolOrigin { session: LEAD.into(), session_bound: true }
    }

    // (A name that only ended in the tool's was taken as it: with another server's queue_show
    // running with the same arguments, a call of Kuvo's passed as the conversation's own.)
    #[test]
    fn a_refused_call_names_the_running_steps_and_nothing_they_were_given() {
        let step = |name: &str, status: &str| json!({"type":"tool","name":name,"state":{"status":status,"input":{"text":"private"}}});
        let rows = [
            json!({"type":"assistant","content":[step("mcp_kuvo_e012729c_call_tool", "running"), step("read", "completed")]}),
            json!({"type":"assistant","content":[step("mcp_kuvo_e012729c_call_tool", "pending"), step("shell", "running")]}),
            json!({"type":"idle"}),
            json!({"type":"assistant","content":[step("earlier", "running")]}),
        ];
        assert_eq!(super::running_steps(&rows), ["mcp_kuvo_e012729c_call_tool", "shell"]);
    }

    #[tokio::test]
    async fn another_servers_tool_of_the_same_name_and_arguments_never_stands_for_kuvos() {
        let bench = Bench::new();
        for caller in [LEAD, HELPER] {
            for name in ["kuvo_queue_show", "mcp__kuvo__queue_show", "kuvo-browser_queue_show", "mcp__kuvo-browser__queue_show"] {
                bench.runs(caller, &[name]);
                let found = bench.show(&item()).await.unwrap_or_else(|| panic!("{caller}'s {name} was refused"));
                assert_eq!((found.root.as_str(), found.session.as_str()), (LEAD, caller), "{name}");
                assert_eq!(found.call, Some(("msg_step".into(), format!("call_{name}"))));
                assert!(bench.show(&json!({ "item": "#6" })).await.is_none(), "{caller}'s {name} stood for other arguments");
            }
            for name in ["other_queue_show", "mcp__other__queue_show", "mcp_other_queue_show", "mcp_kuvo_queue_show", "kuvo_labs_queue_show", "kuvo_integration_other__queue_show"] {
                bench.runs(caller, &[name]);
                assert!(bench.show(&item()).await.is_none(), "{caller}'s {name} stood for Kuvo's");
                // (The Vault's and start_session's way in.)
                assert!(bench.engine.active_tool(caller, "queue_show", &item()).await.is_none(), "{caller}'s {name}");
                assert!(bench.engine.active_tool_named(caller, "queue_show").await.is_none(), "{caller}'s {name}");
            }
        }
        // Another conversation's subagent isn't this one's, whatever it runs.
        bench.runs(STRANGER, &["kuvo_queue_show"]);
        assert!(bench.show(&item()).await.is_none());
    }

    #[tokio::test]
    async fn my_asks_requires_one_unambiguous_caller_on_a_shared_connection() {
        let bench = Bench::new();
        let agents = &bench.agents;
        agents.running.send_modify(|ids| { Arc::make_mut(ids).insert("ses_sibling".into()); });
        let ask = |session: &str| {
            agents.rows.lock().unwrap().insert(session.into(), vec![json!({
                "type":"assistant", "id":"msg_one", "content":[{"type":"tool", "id":"call_one",
                "name":"mcp__kuvo__my_asks", "state":{"status":"running", "input":{}}}]
            })]);
        };
        let who = || async {
            bench.engine.queue_active_tool(LEAD, "my_asks", &json!({}), Some(&origin()), &CancellationToken::new())
                .await.map(|c| c.session)
        };
        ask(STRANGER);
        ask(HELPER);
        assert_eq!(who().await.as_deref(), Some(HELPER));
        assert_eq!(bench.engine.ask_author(LEAD, "my_asks", &json!({})).await.as_deref(), Some(HELPER));
        ask(LEAD);
        assert_eq!(who().await, None);
        assert_eq!(bench.engine.ask_author(LEAD, "my_asks", &json!({})).await, None);
        let approval = bench.engine.approved_tool(LEAD, "my_asks", &json!({}), Some(&origin()),
            super::ToolApproval::Own, None, &CancellationToken::new()).await.unwrap();
        assert!(matches!(approval, ToolApproved::NotRunning));
        agents.rows.lock().unwrap().remove(LEAD);
        ask("ses_sibling");
        assert_eq!(who().await, None);
        agents.rows.lock().unwrap().remove(HELPER);
        assert_eq!(who().await.as_deref(), Some("ses_sibling"));
    }

    #[tokio::test]
    async fn an_idle_parents_key_matches_only_its_live_childs_exact_step() {
        let bench = Bench::new();
        bench.agents.running.send_modify(|ids| {
            Arc::make_mut(ids).remove(LEAD);
        });
        bench.runs(HELPER, &["kuvo_queue_show"]);
        let call = bench.show(&item()).await.unwrap();
        assert_eq!((call.root.as_str(), call.session.as_str()), (LEAD, HELPER));
        assert_eq!(call.call, Some(("msg_step".into(), "call_kuvo_queue_show".into())));
        let shared = QueueToolOrigin { session_bound: false, ..origin() };
        assert!(!bench.engine.queue_tool_still_active(LEAD, "queue_show", &item(), Some(&shared), &call).await);
        assert!(bench.show(&json!({"item":"#6"})).await.is_none());
        bench.runs(STRANGER, &["kuvo_queue_show"]);
        assert!(bench.show(&item()).await.is_none());
        bench.runs(LEAD, &["kuvo_queue_show"]);
        assert!(bench.show(&item()).await.is_none());
        assert!(!bench.engine.queue_tool_still_active(LEAD, "queue_show", &item(), Some(&origin()), &call).await);
        bench.runs(HELPER, &["kuvo_queue_show"]);
        bench.agents.running.send_modify(|ids| {
            Arc::make_mut(ids).remove(HELPER);
        });
        assert!(!bench.engine.queue_tool_still_active(LEAD, "queue_show", &item(), Some(&origin()), &call).await);
    }

    #[tokio::test]
    async fn beside_another_servers_the_call_found_is_kuvos_and_ends_with_it() {
        let bench = Bench::new();
        for caller in [LEAD, HELPER] {
            bench.runs(caller, &["other_queue_show", "kuvo_queue_show"]);
            let found = bench.show(&item()).await.expect("Kuvo's own call");
            assert_eq!(found.call, Some(("msg_step".into(), "call_kuvo_queue_show".into())));
            assert!(bench.engine.queue_tool_still_active(LEAD, "queue_show", &item(), Some(&origin()), &found).await);
            // Kuvo's ended while it was asked about: the other's, still running, doesn't take its place.
            bench.runs(caller, &["other_queue_show"]);
            assert!(!bench.engine.queue_tool_still_active(LEAD, "queue_show", &item(), Some(&origin()), &found).await);
        }
    }

    impl Bench {
        /// queue_show, called while the lead's steps are `before`; approving it takes `takes`
        /// seconds, and the steps are `after` then.
        async fn approved(&self, before: &[&str], takes: u64, after: &'static [&'static str]) -> ToolApproved {
            self.agents.same_calls(before);
            self.agents.asked.lock().unwrap().clear();
            *self.agents.approval.lock().unwrap() = (takes, after);
            self.engine
                .approved_tool(LEAD, "queue_show", &item(), Some(&origin()), ToolApproval::Own, None, &CancellationToken::new())
                .await
                .unwrap()
        }
    }

    // (An agent that made the same call twice in a row was refused the second one.)
    #[tokio::test(start_paused = true)]
    async fn a_call_made_again_is_its_own_steps_though_the_one_before_reads_as_running() {
        let bench = Bench::new();
        // Its step isn't in the transcript yet, or is there beside the one that just ended.
        for before in [&["first"][..], &["first", "again"]] {
            let ToolApproved::Yes(caller) = bench.approved(before, 0, &["again"]).await else {
                panic!("The second call was refused.");
            };
            assert_eq!(caller.call, Some(("msg_step".into(), "again".into())));
            // Approved for itself: the first one's approval isn't taken for it.
            let asked = bench.agents.asked.lock().unwrap();
            assert_eq!((asked.len(), asked.last()), (2, Some(&Some("again".to_owned()))));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_whose_step_ended_while_it_was_approved_is_refused() {
        let bench = Bench::new();
        assert!(matches!(bench.approved(&["first"], 0, &[]).await, ToolApproved::NotRunning));
        // Long after it arrived, the same call made again isn't this one.
        assert!(matches!(bench.approved(&["first"], 60, &["again"]).await, ToolApproved::NotRunning));
        assert_eq!(bench.agents.asked.lock().unwrap().len(), 1);
    }
}
