//! Bots' side of the coding agents: a bot's conversation made, told what it is, renamed, put on
//! another model and read, as the box's bot routes reach the agents.

use kuvo_server::Refusal;
use serde_json::Value;

use crate::{Engine, NoteEdits, lifetime::Demand, wake_port::Unreachable};

/// The coding agents' conversations here, for bots and the work they do.
pub struct BotEngine {
    engine: Engine,
}

impl Engine {
    /// The coding agents' conversations, where they run on this computer.
    pub fn bot_engine(&self) -> Option<BotEngine> {
        let bots = self.work_engine();
        bots.agents_here().then_some(bots)
    }

    /// As `bot_engine`, also where they don't run here (each read then finds nothing).
    pub fn work_engine(&self) -> BotEngine {
        BotEngine {
            engine: self.clone(),
        }
    }
}

impl BotEngine {
    /// A conversation's record, as clients read it; why not where it isn't here.
    pub async fn session_data(&self, session: &str) -> Result<Value, Unreachable> {
        let theirs = self.engine.agent_session(session).await.map_err(|_| {
            Unreachable("The coding agents on this computer aren't answering.".into())
        });
        match theirs? {
            Some((_, header)) => Ok(Value::Object(header)),
            None => Err(Unreachable("That conversation isn't here.".into())),
        }
    }

    /// The coding agents' conversations here, and whether each is in a turn; none where they
    /// aren't answering.
    pub async fn agent_sessions(&self) -> Vec<(Value, bool)> {
        let Some(source) = self.engine.agent_sessions.get().cloned() else {
            return Vec::new();
        };
        let rows = source.inventory().await.unwrap_or_default();
        rows.into_iter()
            .map(|row| (Value::Object(row.header), row.running))
            .collect()
    }

    /// The conversation's turn stopped; whether it was.
    pub async fn interrupt(&self, session: &str) -> bool {
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        source.interrupt(session, false).await.unwrap_or(false)
    }

    /// The conversation summarized: `compacting` now, or `waiting` for its turn to end; why not.
    pub async fn compact(&self, session: &str) -> Result<&'static str, Unreachable> {
        let source = self.theirs(session).await;
        let source = source.ok_or_else(|| Unreachable("That conversation isn't here.".into()))?;
        let summarized = source.compact(session).await;
        summarized.map_err(|error| Unreachable(error.to_string()))
    }

    /// What the conversation asks now: its permissions and its questions; none where it isn't
    /// here.
    pub async fn asks(&self, session: &str) -> Option<(Vec<Value>, Vec<Value>)> {
        self.theirs(session).await?.asks(session).await.ok()
    }

    /// Its ask `ask` answered with `body` (a permission's `decision`, a question's `answer`).
    pub async fn answer(&self, session: &str, ask: &str, body: Value) -> Result<(), Unreachable> {
        let source = self.theirs(session).await;
        let source = source.ok_or_else(|| Unreachable("That conversation isn't here.".into()))?;
        let answered = source.answer_ask(session, ask, body).await;
        answered.map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Unreachable("That was answered already.".into()),
            _ => Unreachable(error.to_string()),
        })
    }

    /// The conversations in a turn now.
    pub async fn running_ids(&self) -> std::collections::HashSet<String> {
        let Some(source) = self.engine.agent_sessions.get().cloned() else {
            return Default::default();
        };
        let rows = source.listing().await.unwrap_or_default();
        let turns = rows.into_iter().filter(|row| row.running);
        turns.filter_map(|row| row.header.get("id")?.as_str().map(str::to_owned)).collect()
    }

    /// The `most` conversations changed last that no other started (no `parentID`), the latest
    /// first; the others aren't copied (#5263).
    pub async fn newest_roots(&self, most: usize) -> Vec<Value> {
        let Some(source) = self.engine.agent_sessions.get().cloned() else {
            return Vec::new();
        };
        let rows = source.listing().await.unwrap_or_default();
        let updated = |header: &serde_json::Map<String, Value>| {
            header.get("time").and_then(|time| time["updated"].as_f64()).unwrap_or(0.0)
        };
        let mut roots: Vec<_> = rows
            .iter()
            .filter(|row| row.header.get("parentID").is_none_or(Value::is_null))
            .collect();
        roots.sort_by(|a, b| updated(&b.header).total_cmp(&updated(&a.header)));
        roots.into_iter().take(most).map(|row| Value::Object(row.header.as_ref().clone())).collect()
    }

    /// As `agent_sessions`, only those `keep` keeps: the others aren't copied (#5263).
    pub async fn agent_sessions_where(
        &self,
        keep: impl Fn(&serde_json::Map<String, Value>, bool) -> bool,
    ) -> Vec<(Value, bool)> {
        let Some(source) = self.engine.agent_sessions.get().cloned() else {
            return Vec::new();
        };
        let rows = source.listing().await.unwrap_or_default();
        rows.into_iter()
            .filter(|row| keep(&row.header, row.running))
            .map(|row| (Value::Object(std::sync::Arc::unwrap_or_clone(row.header)), row.running))
            .collect()
    }

    /// A conversation's last `limit` rows, newest first; none where it isn't here.
    pub async fn agent_recent(&self, session: &str, limit: u32) -> Option<Vec<Value>> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        source.recent(session, limit).await.ok()
    }

    /// Up to `limit` of a conversation's rows before `message`, newest first; none where it
    /// isn't here, or can't be read a page at a time.
    pub async fn agent_before(&self, session: &str, message: &str, limit: u32) -> Option<Vec<Value>> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        source.before(session, message, limit).await.ok()?
    }

    /// A conversation's whole transcript, newest first; none where it isn't here.
    pub async fn agent_transcript(&self, session: &str) -> Option<Vec<Value>> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        let mut rows = source.transcript(session).await.ok()??;
        rows.reverse();
        Some(rows)
    }

    /// What a coding agents' conversation left running besides its turn, stopped through its
    /// agent; `None` where it isn't here, or the agents aren't answering.
    pub async fn stop_agent_background(&self, session: &str) -> Option<bool> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        source.stop_background(session).await.ok()
    }

    /// What a coding agents' conversation left running besides its turn, as
    /// `run/work/background.json` keeps it; none for nothing, or where it isn't here.
    pub async fn left_running(&self, session: &str) -> Option<Value> {
        let source = self.engine.agent_sessions.get()?;
        source.left_running(session).await.ok().flatten()
    }

    /// Told as what any of their conversations left running changes.
    pub fn left_running_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.engine.agent_sessions.get()?.left_running_changes()
    }

    /// Why the conversation's line is held at a usage limit, in words; none where it isn't.
    pub async fn limit_stop(&self, session: &str) -> Option<String> {
        let queue = self.engine.queues.get(session).await.ok()?;
        queue.limit_line(&self.engine.home)
    }

    /// Whether the coding agents have the conversation.
    pub async fn has_session(&self, session: &str) -> bool {
        self.theirs(session).await.is_some()
    }

    /// The model a new conversation starts on here, by the box's rule (`models.rs`): the default,
    /// else the first that runs. `None` while that can't be said; `Some(None)` for none.
    /// (OpenCode's kept models stand in while it isn't running: nothing is started for this.)
    pub async fn starting_model(&self, directory: &str) -> Option<Option<Value>> {
        let lease = self.engine.opencode(Demand::Passive).await;
        crate::models::starting_here(&self.engine, lease.as_ref(), directory).await
    }

    /// The conversation's rules and notes changed in its turn, as `change` makes them from the
    /// conversation as it is then (nothing for no change). Refused where it isn't there.
    pub async fn rewrite(
        &self,
        session: &str,
        change: impl FnOnce(&Value) -> Option<NoteEdits>,
    ) -> Result<(), Refusal> {
        if let Some((source, header)) = self.engine.agent_session(session).await? {
            let mut metadata = header
                .get("metadata")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let Some(edits) = change(&Value::Object(header)) else {
                return Ok(());
            };
            let Some(mut patch) = edits.change(&mut metadata) else {
                return Ok(());
            };
            let patch = crate::AgentSessionPatch {
                title: None,
                permissions: patch.get_mut("permissions").map(Value::take),
                metadata: patch
                    .get_mut("metadata")
                    .and_then(|metadata| metadata.as_object_mut().map(std::mem::take)),
            };
            let saved = source.update(session, patch).await.map_err(|error| {
                Refusal::new(http::StatusCode::SERVICE_UNAVAILABLE, error.to_string())
            })?;
            return saved.map(|_| ()).ok_or_else(|| {
                Refusal::new(http::StatusCode::NOT_FOUND, "That conversation isn't here.")
            });
        }
        Err(Refusal::new(
            http::StatusCode::NOT_FOUND,
            "That conversation isn't here.",
        ))
    }
}

/// A bot's conversation with the coding agents: made, renamed, put on another model, told what it
/// is, greeted, and taken away.
impl BotEngine {
    /// Whether the coding agents run on this computer.
    pub(crate) fn agents_here(&self) -> bool {
        self.engine.agent_sessions.get().is_some()
    }

    /// The models the coding agents run here, as the picker lists them; none where they can't
    /// say.
    pub async fn agent_models(&self) -> Vec<Value> {
        let Some(models) = self.engine.agent_models.as_ref() else {
            return Vec::new();
        };
        match models.catalog(false).await {
            Ok(catalog) => catalog.models().collect(),
            Err(_) => Vec::new(),
        }
    }

    /// The coding agents, where `session` is one of their conversations.
    async fn theirs(&self, session: &str) -> Option<std::sync::Arc<dyn crate::AgentSessionSource>> {
        Some(self.engine.agent_session(session).await.ok()??.0)
    }

    /// A coding agent's conversation made, `body` as `POST api/session` takes it: as made.
    pub async fn agent_create(&self, body: Value) -> Result<Value, Unreachable> {
        let _rental = kuvo_os::rental::enter().map_err(|_| Unreachable("The rented computer cannot take work right now.".into()))?;
        let source = self.engine.agent_sessions.get().cloned();
        let source = source
            .ok_or_else(|| Unreachable("The coding agents aren’t on this computer.".into()))?;
        crate::start_session::create_on_agents(&self.engine, source.as_ref(), body)
            .await
            .map_err(|error| Unreachable(error.to_string()))
    }

    /// Make a guide conversation without inference, with its first assistant message.
    pub async fn agent_create_primary(
        &self, id: &str, body: Value, greeting: &str,
    ) -> Result<Value, Unreachable> {
        let _rental = kuvo_os::rental::enter().map_err(|_| Unreachable("The rented computer cannot take work right now.".into()))?;
        let source = self.engine.agent_sessions.get()
            .ok_or_else(|| Unreachable("The coding agents aren’t on this computer.".into()))?;
        let new = crate::NewAgentSession {
            id: id.into(),
            directory: body["location"]["directory"].as_str().unwrap_or_default().into(),
            agent: None,
            model: body["model"].clone(),
            title: body["title"].as_str().map(str::to_owned),
            permissions: body.get("permissions").cloned(),
            metadata: body["metadata"].as_object().cloned().unwrap_or_default(),
        };
        source.create_primary(new, greeting).await.map(Value::Object)
            .map_err(|error| Unreachable(error.to_string()))
    }

    /// The conversation renamed; whether it was.
    pub async fn rename(&self, session: &str, title: &str) -> bool {
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        let patch = crate::AgentSessionPatch {
            title: Some(title.to_owned()),
            permissions: None,
            metadata: None,
        };
        matches!(source.update(session, patch).await, Ok(Some(_)))
    }

    /// The conversation put on `model` from its next turn; whether it was.
    pub async fn select_model(&self, session: &str, model: &Value) -> bool {
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        let chosen = source.select_model(session, model.clone());
        chosen.await.unwrap_or(false)
    }

    /// What a coding agents' conversation is told under `key`: `None` where it isn't theirs
    /// (or they can't say), `Some(None)` for nothing.
    pub async fn agent_told(&self, session: &str, key: &str) -> Option<Option<String>> {
        let entries = self.theirs(session).await?.instructions(session).await;
        let entries = entries.ok()??;
        Some(entries.get(key).and_then(Value::as_str).map(str::to_owned))
    }

    /// A coding agents' conversation told `text` under `key`: `None` where it isn't theirs,
    /// else whether it was.
    pub async fn agent_tell(&self, session: &str, key: &str, text: &str) -> Option<bool> {
        let source = self.theirs(session).await?;
        let told = source.set_instruction(session, key, Some(text.to_owned()));
        Some(told.await.unwrap_or(false))
    }

    /// `text` sent into the conversation as `message`, its turn started; whether it got there.
    pub async fn agent_prompt(&self, session: &str, message: &str, text: &str) -> bool {
        let Ok(_rental) = kuvo_os::rental::enter() else { return false; };
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        let parts = serde_json::json!({ "kuvo": { "parts": crate::parts::read_parts(text) } });
        let prompt = crate::AgentPrompt {
            id: message.to_owned(),
            text: text.to_owned(),
            metadata: parts.as_object().cloned(),
        };
        source.prompt(session, prompt).await.is_ok()
    }

    /// A message from Kuvo Code into a coding agent's conversation.
    pub async fn agent_synthetic(&self, session: &str, text: &str, description: &str) -> bool {
        let Ok(_rental) = kuvo_os::rental::enter() else { return false; };
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        let description = Some(description.to_owned());
        source
            .synthetic(session, text.to_owned(), description)
            .await
            .is_ok()
    }

    /// A coding agent's conversation taken away; whether it's gone (or wasn't there).
    pub async fn delete_agent_session(&self, session: &str) -> bool {
        let Some(source) = self.engine.agent_sessions.get().cloned() else {
            return false;
        };
        match source.session(session).await {
            Ok(Some(_)) => {
                if source.delete(session).await.is_err() {
                    return false;
                }
                self.engine.deleted_attachments(session).await;
                source.confirm_deleted(session).await.unwrap_or(false)
            }
            Ok(None) => source.confirm_deleted(session).await.unwrap_or(false),
            Err(_) => false,
        }
    }
}

