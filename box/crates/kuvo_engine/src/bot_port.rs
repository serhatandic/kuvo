//! Bots' side of the coding agents: a bot's conversation made, told what it is, renamed, put on
//! another model and read, as the box's bot routes reach the agents.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use kuvo_server::Refusal;
use serde_json::Value;

use crate::{Engine, NoteEdits, lifetime::Demand, wake_port::Unreachable};

/// The coding agents' conversations here, for bots and the work they do.
pub struct BotEngine {
    pub(crate) engine: Engine,
}

impl Engine {
    /// Look up the starter in the current bot directory. A session's saved attribution
    /// alone can outlive the bot that started it.
    pub fn with_bot_starter(mut self, lookup: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.bot_starter = Arc::new(lookup);
        self
    }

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
    /// Whether `ask` of `session` is its starter's to answer now, not the person's (`asks::whose`).
    pub async fn is_starters_ask(&self, session: &Value, ask: &str) -> bool {
        let (Some(id), notes) = (session["id"].as_str(), session["metadata"]["kuvo"].as_object()) else { return false };
        let Some(starter) = crate::start_session::ask_starter(notes) else { return false };
        let archived = self.engine.archived_here(starter).await;
        crate::asks::whose::Whose::read(&self.engine.home).await
            .is_starters(id, ask, notes, |_| archived, self.engine.bot_starter.as_ref())
    }

    /// A native question or permission the agent cannot work past. A posted
    /// question stays up while the agent works, so it doesn't block a steer.
    pub fn blocked_on_ask(&self, session: &str) -> bool {
        self.engine.agent_source().and_then(|source| source.waiting()).is_some_and(|waiting| {
            waiting.borrow().iter().any(|ask| ask.session == session && ask.ask != crate::AgentAsk::PostedQuestion)
        })
    }

    /// What the conversations here ask now: whose, and each ask's id.
    pub fn waiting_asks(&self) -> Vec<(String, String)> {
        let waiting = self.engine.agent_source().and_then(|source| source.waiting());
        waiting.map(|asks| asks.borrow().iter().map(|ask| (ask.session.clone(), ask.id.clone())).collect()).unwrap_or_default()
    }

    /// A conversation's record, as clients read it; why not where it isn't here.
    pub async fn session_data(&self, session: &str) -> Result<Value, Unreachable> {
        let gone = || Unreachable("That conversation isn't here.".into());
        self.session_here(session).await?.ok_or_else(gone)
    }

    /// As `session_data`, none where the conversation isn't here: one that couldn't be read may be.
    pub async fn session_here(&self, session: &str) -> Result<Option<Value>, Unreachable> {
        let theirs = self.engine.agent_session(session).await.map_err(|_| {
            Unreachable("The coding agents on this computer aren't answering.".into())
        });
        Ok(theirs?.map(|(_, header)| Value::Object(header)))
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

    /// The session that a start's call made, by its mark. Where one may have been made (`begun`),
    /// it's an error if any conversation here can't be read: it could be that one.
    pub async fn session_of_call(&self, call: &str, begun: bool) -> std::io::Result<Option<Value>> {
        let source = self.engine.agent_sessions.get()
            .ok_or_else(|| std::io::Error::other("The coding agents aren't ready yet."))?;
        let rows = if begun { source.worktree_inventory().await? } else { source.inventory().await? };
        Ok(rows.into_iter().map(|row| Value::Object(row.header))
            .find(|header| header["parentID"].is_null() && header["metadata"]["kuvo"]["call"] == call))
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
            std::io::ErrorKind::NotFound => Unreachable("That ask is no longer open. Check list_sessions.".into()),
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
        let mut rows = source.recent(session, limit).await.ok()?;
        self.engine.read_notes(session, &mut rows).await;
        Some(rows)
    }

    /// Up to `limit` of a conversation's rows before `message`, newest first; none where it
    /// isn't here, or can't be read a page at a time.
    pub async fn agent_before(&self, session: &str, message: &str, limit: u32) -> Option<Vec<Value>> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        let mut rows = source.before(session, message, limit).await.ok()??;
        self.engine.read_notes(session, &mut rows).await;
        Some(rows)
    }

    /// A conversation's whole transcript, newest first; none where it isn't here.
    pub async fn agent_transcript(&self, session: &str) -> Option<Vec<Value>> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        let mut rows = source.transcript(session).await.ok()??;
        self.engine.read_notes(session, &mut rows).await;
        rows.reverse();
        Some(rows)
    }

    /// The turn under way in a conversation here, one still starting too.
    pub async fn current_turn(&self, session: &str) -> Option<String> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        source.current_turn(session).await.ok()?
    }

    /// What a coding agents' conversation left running besides its turn, stopped through its
    /// agent; `None` where it isn't here, or the agents aren't answering.
    pub async fn stop_agent_background(&self, session: &str) -> Option<bool> {
        let (source, _) = self.engine.agent_session(session).await.ok()??;
        source.stop_background(session).await.ok()
    }

    /// What a stopped conversation's turn left running, stopped again once that turn ends (waiting
    /// `turn_end` at most for it): an agent tells what a turn left running only as it ends, and
    /// sometimes a moment later. Each time it tells of something new, that's stopped as it's told;
    /// at `within` after the turn's end it's all stopped once more (a command that ignored its
    /// stop, or a subagent its list doesn't show), as the agent may say nothing more of it. Over
    /// early once a new turn starts.
    pub async fn stop_left_running(&self, session: &str, turn_end: Duration, within: Duration) {
        if !self.engine.agent_turn_ended(session, turn_end).await {
            return;
        }
        let source = self.engine.agent_sessions.get().cloned();
        // (Followed before the stop at the turn's end: what's told after it is heard of.)
        let changes = source.as_ref().and_then(|source| source.left_running_changes());
        self.stop_agent_background(session).await;
        let (Some(source), Some(mut changes)) = (source, changes) else {
            return;
        };
        let until = tokio::time::Instant::now() + within;
        let source: Arc<dyn crate::AgentSessionSource> = source;
        let mut stopped = None;
        loop {
            let told = tokio::time::timeout_at(until, changes.changed()).await;
            if !self.engine.agent_turn_ended(session, Duration::ZERO).await {
                return;
            }
            if !matches!(told, Ok(Ok(()))) {
                self.stop_agent_background(session).await;
                return;
            }
            let left = source.left_running(session).await.ok().flatten();
            if left.is_some() && left != stopped {
                self.stop_agent_background(session).await;
            }
            stopped = left;
        }
    }

    /// What a coding agents' conversation left running besides its turn, as
    /// `run/work/background/` keeps it; none for nothing, or where it isn't here.
    pub async fn left_running(&self, session: &str) -> Option<Value> {
        let source = self.engine.agent_sessions.get()?;
        source.left_running(session).await.ok().flatten()
    }

    /// As `left_running`, for every conversation that left something.
    pub async fn all_left_running(&self) -> BTreeMap<String, Value> {
        let Some(source) = self.engine.agent_sessions.get() else {
            return BTreeMap::new();
        };
        source.all_left_running().await.unwrap_or_default()
    }

    /// The conversations that ask something now; none where only `asks` of each can say.
    pub async fn asking(&self) -> Option<BTreeSet<String>> {
        let Some(source) = self.engine.agent_sessions.get() else {
            return Some(BTreeSet::new());
        };
        source.asking().await.unwrap_or_else(|_| Some(BTreeSet::new()))
    }

    /// Whether something the conversation left running ended, and its agent is still to go on with
    /// it in a turn of its own.
    pub fn completion_waits(&self, session: &str) -> bool {
        self.engine.agent_sessions.get().is_some_and(|source| source.completion_waits(session))
    }

    /// Told as what any of their conversations left running changes.
    pub fn left_running_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.engine.agent_sessions.get()?.left_running_changes()
    }

    /// How the queue will resume after this failure, if it will do so by itself.
    pub async fn limit_resume(&self, session: &str, error: &Value) -> Option<crate::LimitResume> {
        crate::queue::limit::automatic_resume(&self.engine, session, error).await
    }

    /// Whether a turn that ended at a limit at `ended` goes on by itself, as its queue is now.
    pub async fn limit_goes_on(&self, session: &str, ended: u64) -> bool {
        crate::queue::limit::goes_on_still(&self.engine, session, ended).await
    }

    /// Whether the conversation is held at a usage limit or cap it goes on after by itself: when,
    /// where that's known.
    pub async fn limit_until(&self, session: &str) -> Option<Option<u64>> {
        let queue = self.engine.queues.get(session).await.ok()?;
        queue.limit_until()
    }

    /// Told as any conversation's queue changes.
    pub fn queue_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.engine.queues.changes()
    }

    /// Told as any conversation stops at a limit or goes on.
    pub fn limit_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.engine.queues.limit_changes()
    }

    /// Why the conversation's line is held at a usage limit, in words; none where it isn't.
    pub async fn limit_stop(&self, session: &str) -> Option<String> {
        let queue = self.engine.queues.get(session).await.ok()?;
        queue.limit_line(&self.engine.home)
    }

    /// As `limit_stop`, for every conversation held at one.
    pub async fn limit_stops(&self) -> BTreeMap<String, String> {
        self.engine.queues.limit_lines(&self.engine.home).await.unwrap_or_default()
    }

    /// Whether the conversation stopped at a usage limit and may go on by itself once it's over.
    pub async fn waits_at_limit(&self, session: &str) -> bool {
        self.engine.queues.get(session).await.is_ok_and(|queue| queue.waits_at_limit())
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

    /// The model a new conversation starts on here, by the box's rule, using only what the box
    /// knows: never asks a coding agent to list its models, so making the welcome bot as the box
    /// starts never launches one.
    pub async fn starting_model_known(&self, directory: &str) -> Option<Option<Value>> {
        let lease = self.engine.opencode(Demand::Passive).await;
        crate::models::starting_here_without_asking(&self.engine, lease.as_ref(), directory).await
    }

    /// A model to keep for Chief. Preserve a model already selected for
    /// the conversation, including one chosen by its first turn, unless it's `stand_in`: the free
    /// one he was given for want of an agent.
    pub async fn welcome_model(&self, session: &str, stand_in: Option<&Value>) -> Option<Value> {
        let header = self.session_data(session).await.ok()?;
        let model = &header["model"];
        if model["providerID"].is_string()
            && !stand_in.is_some_and(|free| (&free["providerID"], &free["id"]) == (&model["providerID"], &model["id"]))
        {
            return Some(model.clone());
        }
        let lease = self.engine.opencode(Demand::Passive).await;
        crate::models::starting_here_with(&self.engine, lease.as_ref(), "", crate::models::StartFor::Welcome).await.flatten()
    }

    /// OpenCode's own models that are free now ([`crate::Engine::ask_free_models`]).
    pub async fn free_models(&self) -> Option<Vec<(String, String)>> {
        self.engine.ask_free_models().await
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

    /// Every model that runs here, as the picker lists them: the coding agents' own, then those
    /// of OpenCode's providers. None where nobody can say.
    pub async fn models(&self) -> Vec<Value> {
        let mut models = self.engine.offered_models().await.models;
        models.sort_by_key(|model| model["side"] == "engine");
        models
    }

    /// The same, to look `wanted` up: OpenCode is started for it where it never said what it has.
    pub async fn models_with(&self, wanted: &Value) -> Vec<Value> {
        let _running = crate::start_session::start_unknown(&self.engine, Some(wanted)).await;
        self.models().await
    }

    /// The coding agents, where `session` is one of their conversations.
    pub(crate) async fn theirs(&self, session: &str) -> Option<std::sync::Arc<dyn crate::AgentSessionSource>> {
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

    /// A coding agent's conversation made, `body` as `POST api/session` takes it, already holding
    /// `rows` (a past chat brought over), with no turn started: as made.
    pub async fn agent_create_with_history(&self, body: Value, rows: Vec<Value>) -> Result<Value, Unreachable> {
        let _rental = kuvo_os::rental::enter().map_err(|_| Unreachable("The rented computer cannot take work right now.".into()))?;
        let source = self.engine.agent_sessions.get().cloned()
            .ok_or_else(|| Unreachable("The coding agents aren’t on this computer.".into()))?;
        let id = crate::send::new_id_with(&self.engine, "ses").map_err(|_| Unreachable("No session ID could be made.".into()))?;
        let new = crate::NewAgentSession {
            id,
            directory: body["location"]["directory"].as_str().unwrap_or_default().into(),
            agent: None,
            model: body["model"].clone(),
            title: body["title"].as_str().map(str::to_owned),
            permissions: body.get("permissions").cloned(),
            metadata: body["metadata"].as_object().cloned().unwrap_or_default(),
        };
        source.create_with_history(new, rows).await.map(Value::Object)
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

    /// The conversation put on `model`, as its person's pick is: a turn under way goes on there once
    /// the step it's at is done. Whether it was.
    pub async fn select_model_if_unchanged(&self, session: &str, before: &Value, model: &Value) -> bool {
        let _turn = self.engine.turn(session).await;
        let Ok(_move) = crate::session_move::admit(&self.engine, session, None).await else { return false };
        let Ok(header) = self.session_data(session).await else { return false };
        if header["model"] != *before { return false; }
        self.select_model(session, model).await
    }

    pub async fn select_model(&self, session: &str, model: &Value) -> bool {
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        let chosen = source.switch_model(session, model.clone(), None);
        chosen.await.is_ok_and(|here| here.is_some())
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

    /// Start the new bot with the user's job under a normal conversation message id.
    pub async fn start_job(&self, session: &str, text: &str) -> bool {
        let Ok(message) = crate::send::new_id(&self.engine) else { return false };
        self.start_job_as(session, &message, text).await
    }

    /// The same, as `message`: sent again, it's taken once.
    pub async fn start_job_as(&self, session: &str, message: &str, text: &str) -> bool {
        self.prompt_as(session, message, text, true).await
    }

    /// `text` sent into the conversation as `message`, its turn started; whether it got there.
    pub async fn agent_prompt(&self, session: &str, message: &str, text: &str) -> bool {
        self.prompt_as(session, message, text, false).await
    }

    /// `person`: whether the person wrote it.
    async fn prompt_as(&self, session: &str, message: &str, text: &str, person: bool) -> bool {
        let Ok(_rental) = kuvo_os::rental::enter() else { return false; };
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        let parts = serde_json::json!({ "kuvo": { "parts": crate::parts::read_parts(text), "person": person } });
        let prompt = crate::AgentPrompt {
            id: message.to_owned(),
            text: text.to_owned(),
            metadata: parts.as_object().cloned(),
        };
        match crate::queue::limit::keep_first(&self.engine, source.as_ref(), session, &prompt).await {
            Ok(true) => true,
            Ok(false) => source.prompt(session, prompt).await.is_ok(),
            Err(_) => false,
        }
    }

    /// A message from Kuvo into a coding agent's conversation.
    pub async fn agent_synthetic(&self, session: &str, text: &str, description: &str) -> bool {
        let Ok(_rental) = kuvo_os::rental::enter() else { return false; };
        let Some(source) = self.theirs(session).await else {
            return false;
        };
        if self.engine.agent_models.is_some() || self.engine.holds(session) {
            let Ok(message) = crate::send::new_id(&self.engine) else { return false; };
            let meta = serde_json::json!({"kuvo":{"note":{"from":"Kuvo","line":description},"answersYou":true}});
            let prompt = crate::AgentLinePrompt {
                id: message, text: text.to_owned(), files: vec![], queue: true, send_now: false,
                metadata: meta.as_object().cloned(),
            };
            match self.engine.keep_agent_prompt_at_cap(session, prompt).await {
                Ok(true) => return true,
                Ok(false) => {},
                Err(_) => return false,
            }
        }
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
        // (Side chats beside it go with it, as with any conversation deleted.)
        crate::sessions::delete_sides(&self.engine, None, session).await;
        match source.session(session).await {
            Ok(Some(_)) => {
                if source.delete(session).await.is_err() {
                    self.engine.search_words.wake();
                    return false;
                }
                self.engine.forget_words(session);
                self.engine.deleted_attachments(session);
                source.confirm_deleted(session).await.unwrap_or(false)
            }
            Ok(None) => {
                self.engine.forget_words(session);
                source.confirm_deleted(session).await.unwrap_or(false)
            }
            Err(_) => false,
        }
    }
}


#[cfg(test)]
mod stop_tests {
    //! A stopped conversation's turn that left something running, through a stand-in coding agent
    //! that tells of it as it chooses and may ignore a stop. The engine is real; the clock waits.

    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use serde_json::{Map, Value, json};
    use tokio::{sync::watch, time::Instant};

    use crate::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};

    const SESSION: &str = "ses_leftRunning";
    const WITHIN: Duration = Duration::from_millis(4200);

    /// An agent whose stops change nothing: what it left running stays until it says otherwise.
    struct Agent {
        running: watch::Sender<Arc<BTreeSet<String>>>,
        left: Mutex<Option<Value>>,
        changes: watch::Sender<u64>,
        stops: Mutex<Vec<Instant>>,
    }

    impl Agent {
        fn tell(&self, left: Option<Value>) {
            *self.left.lock().unwrap() = left;
            self.changes.send_modify(|count| *count += 1);
        }
        fn in_turn(&self, turn: bool) {
            let running = if turn { BTreeSet::from([SESSION.to_owned()]) } else { BTreeSet::new() };
            self.running.send_replace(Arc::new(running));
        }
    }

    impl AgentSessionSource for Agent {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
            Box::pin(async move { Ok((id == SESSION).then(|| json!({"id": SESSION}).as_object().unwrap().clone())) })
        }
        fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
            Some(self.running.subscribe())
        }
        fn stop_background<'a>(&'a self, _: &'a str) -> AgentCall<'a, bool> {
            self.stops.lock().unwrap().push(Instant::now());
            Box::pin(async { Ok(true) })
        }
        fn left_running<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Value>> {
            let left = self.left.lock().unwrap().clone();
            Box::pin(async move { Ok(left) })
        }
        fn left_running_changes(&self) -> Option<watch::Receiver<u64>> {
            Some(self.changes.subscribe())
        }
    }

    fn agent_in_a_turn() -> (tempfile::TempDir, Engine, Arc<Agent>) {
        let home = tempfile::tempdir().unwrap();
        let agent = Arc::new(Agent {
            running: watch::channel(Arc::new(BTreeSet::from([SESSION.to_owned()]))).0,
            left: Mutex::new(None),
            changes: watch::channel(0).0,
            stops: Mutex::new(Vec::new()),
        });
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(agent.clone());
        (home, engine, agent)
    }

    fn command(id: &str) -> Value {
        json!({"commands": [{"id": id, "command": "npm run dev"}]})
    }

    /// Stopped as its turn ends, again the moment its agent tells of a command it left running
    /// (not on the next of fixed tries), and once more at the end for the command that ignored
    /// both: the agent said nothing more of it.
    #[tokio::test(start_paused = true)]
    async fn what_a_stopped_turn_left_running_is_stopped_as_its_agent_tells_of_it() {
        let (_home, engine, agent) = agent_in_a_turn();
        let stopping = {
            let engine = engine.work_engine();
            tokio::spawn(async move { engine.stop_left_running(SESSION, Duration::from_secs(20), WITHIN).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let ended = Instant::now();
        agent.in_turn(false);
        tokio::time::sleep(Duration::from_millis(500)).await;
        agent.tell(Some(command("shl_late")));
        // (Told again of the same command, still running: it isn't stopped again for that.)
        tokio::time::sleep(Duration::from_millis(500)).await;
        agent.tell(Some(command("shl_late")));
        stopping.await.unwrap();
        let stops: Vec<_> = agent.stops.lock().unwrap().iter().map(|at| *at - ended).collect();
        assert_eq!(stops, [Duration::ZERO, Duration::from_millis(500), WITHIN]);
        assert_eq!(Instant::now() - ended, WITHIN);
    }

    /// With nothing told of after its turn ends, it's stopped then, and once more at the end for
    /// what its agent doesn't list (a subagent the turn waited on); nothing in between.
    #[tokio::test(start_paused = true)]
    async fn a_stopped_turn_with_nothing_told_of_is_stopped_at_its_end_and_once_more() {
        let (_home, engine, agent) = agent_in_a_turn();
        agent.in_turn(false);
        let ended = Instant::now();
        engine.work_engine().stop_left_running(SESSION, Duration::from_secs(20), WITHIN).await;
        let stops: Vec<_> = agent.stops.lock().unwrap().iter().map(|at| *at - ended).collect();
        assert_eq!(stops, [Duration::ZERO, WITHIN]);
    }

    /// A new turn started since (the user wrote to it again) isn't stopped for the old one.
    #[tokio::test(start_paused = true)]
    async fn a_new_turn_since_isnt_stopped() {
        let (_home, engine, agent) = agent_in_a_turn();
        agent.in_turn(false);
        let stopping = {
            let engine = engine.work_engine();
            tokio::spawn(async move { engine.stop_left_running(SESSION, Duration::from_secs(20), WITHIN).await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        agent.in_turn(true);
        agent.tell(Some(command("shl_new")));
        stopping.await.unwrap();
        assert_eq!(agent.stops.lock().unwrap().len(), 1);
    }
}
