//! Read saved agent conversations through the resident.

use http::StatusCode;
use kuvo_agents::acp::opencode_history::OpenCodeHistory;
use kuvo_agents::live_asks::{Ask, Ended, PendingAsk, Reply};
use kuvo_agents::{
    accounts::{AgentKind, Provider},
    inbox::{Delivery, Input},
    live_asks::AskKey,
    resident::ResidentAgents,
    session::Answer,
    session_store::{NewSession, SessionPatch, Viewed},
    session_view,
};
use kuvo_agents::{
    session_runs::{Cancelled, Edited, LineEdit, SessionRuns, Switched},
    session_store::{MessageOrder, SessionStore},
};
use kuvo_engine::{
    AgentAsk, AgentCall, AgentDecided, AgentEdit, AgentEvent, AgentEventHub, AgentEvents, AgentLineEdit,
    AgentLinePrompt, AgentListedRow, AgentListingRead, AgentPrompt, AgentSessionPatch,
    AgentSessionRead, AgentSessionRow, AgentSessionSource, AgentTakeBack, AgentWaiting,
    NewAgentSession, PlanLimitContext,
};
use kuvo_protocol::routes::{
    delete_kuvo_agents_api_session_id_background as stop_background,
    delete_kuvo_agents_api_shell_id as stop_command, get_kuvo_agents_api_session_active as active,
    get_kuvo_agents_api_session_id as read, get_kuvo_agents_api_session_id_message as transcript,
    post_kuvo_agents_api_session_id_model as select_model,
    patch_kuvo_agents_api_session_id_summarize as summarize,
    types::{
        GetKuvoAgentsApiSessionIdMessageStatus200Cursor as Cursor, GetKuvoAgentsApiSessionIdMessageStatus200Found as FoundWords,
        GetKuvoAgentsApiSessionIdMessageStatus200FoundPlacesItem as FoundPlace,
    },
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};
use std::io;
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};
use tokio::sync::{broadcast, watch};

#[derive(Clone)]
pub(crate) struct Inventory {
    pub store: SessionStore,
    pub running: Option<SessionRuns>,
    pub home: std::path::PathBuf,
    pub agents: Option<ResidentAgents>,
    /// OpenCode's conversations from before it was a coding agent here.
    pub opencode: Option<OpenCodeHistory>,
    /// The conversations' events in the engine's words, fed once for every listener (made as the
    /// first one follows them).
    pub events: Arc<std::sync::OnceLock<AgentEventHub>>,
}

/// Files are released only when the saved conversation store and OpenCode's old
/// history can both account for them. Neither requires an agent process to run.
pub(crate) struct AttachmentInventory {
    pub store: SessionStore,
    pub opencode: OpenCodeHistory,
    pub home: std::path::PathBuf,
}

impl kuvo_engine::AttachmentSource for AttachmentInventory {
    fn conversations(
        &self,
    ) -> kuvo_engine::AttachmentRead<'_, BTreeMap<String, Option<String>>> {
        Box::pin(async move {
            let mut stamps = self.store.retention_stamps().await?;
            let home = kuvo_store::home::Home::new(self.home.clone())?;
            let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
            if !runtime.retention_held_sessions().await?.iter().all(|id| stamps.contains_key(id)) {
                return Err(io::Error::other("A held coding-agent conversation couldn't be read."));
            }
            for header in self.opencode.retention_headers().await? {
                let id = header.get("id").and_then(Value::as_str)
                    .ok_or_else(|| io::Error::other("Missing conversation ID"))?;
                let older = header.get("stamp").and_then(Value::as_str);
                // (Its rows here and there: both are read.)
                let stamp = match stamps.get(id) {
                    Some(here) => here.as_ref().zip(older).map(|(here, older)| format!("{here}{older}")),
                    None => older.map(str::to_owned),
                };
                stamps.insert(id.to_owned(), stamp);
            }
            Ok(stamps)
        })
    }

    fn transcript<'a>(
        &'a self,
        session: &'a str,
        visit: kuvo_engine::AttachmentVisitor,
    ) -> kuvo_engine::AttachmentRead<'a, ()> {
        Box::pin(async move {
            let visit = std::sync::Arc::new(std::sync::Mutex::new(visit));
            let saved = {
                let visit = visit.clone();
                self.store
                    .visit_retention_transcript(session, move |rows| {
                        visit.lock().expect("attachment visitor")(rows);
                    })
                    .await?
            };
            let older = {
                let visit = visit.clone();
                self.opencode
                    .visit_retention_transcript(session, move |rows| {
                        visit.lock().expect("attachment visitor")(rows);
                    })
                    .await?
            };
            if saved.is_none() && older.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "A conversation changed during attachment retention.",
                ));
            }
            Ok(())
        })
    }

    fn protected(&self, session: &str) -> bool {
        kuvo_peers::moves::protects_attachments(
            &self.home.join("run"),
            session,
            kuvo_peers::setup_lists::system_clock(),
        )
    }
}

impl Inventory {
    /// The conversation put on `model`, said on the agents' feed where it changed: whether it did,
    /// or `None` for one not here. `said`: a line it shows of who changed it.
    async fn select_model(&self, id: &str, model: Value, said: Option<String>) -> io::Result<Option<bool>> {
        let (Some(runs), Some(agents)) = (&self.running, &self.agents) else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let Some(changed) = runs.select_model(id, model.clone(), said, agents).await? else {
            return Ok(None);
        };
        let differs = changed.is_some();
        if let Some(previous) = changed {
            let mut data = serde_json::json!({ "sessionID": id, "model": model });
            if !previous.is_null() {
                data["previous"] = previous;
            }
            let directory = self
                .store
                .read(id)
                .await
                .ok()
                .flatten()
                .and_then(|header| header.directory().map(str::to_owned));
            // (Its queue hears it too: one held at the old model's or account's limit goes on.)
            if let Some(hub) = self.events.get() {
                hub.send(kuvo_engine::AgentEvent { session: id.to_owned(), kind: "session.model.selected", data: data.clone(), sequence: None });
            }
            agents
                .feed()
                .emit_from("session.model.selected", data, directory);
        }
        Ok(Some(differs))
    }

    /// The conversation put on `model`, by its person or its lead (`said`): a turn under way goes on
    /// there once the step it's at is done. Whether it's here, and that turn. The model it's on
    /// already, picked again, changes nothing.
    async fn switch_model(&self, id: &str, model: Value, said: Option<String>) -> io::Result<Option<Option<Switched>>> {
        Ok(match self.select_model(id, model, said).await? {
            None => None,
            Some(false) => Some(None),
            Some(true) => Some(self.runs()?.switch_turn(id).await),
        })
    }

    /// The agents' feed, where there are agents here.
    fn feed(&self) -> Option<&kuvo_agents::feed::Feed> {
        self.agents.as_ref().map(ResidentAgents::feed)
    }

    /// Whether the runtime of `kind` summarizes when asked; unknown runtimes keep what their
    /// agent kind offers.
    fn summarizes(&self, kind: AgentKind) -> bool {
        self.agents.as_ref().is_none_or(|agents| {
            agents
                .roster()
                .all()
                .iter()
                .filter(|entry| entry.account.kind == kind)
                .all(|entry| entry.agent.compacts())
        })
    }

    /// The window its agent lists for the conversation's model (not one it's still guessing).
    async fn listed_window(&self, fields: &Map<String, Value>) -> Option<u64> {
        let model = fields.get("contextModel").or_else(|| fields.get("model"))?;
        let provider = Provider::of_model(model["providerID"].as_str()?)?;
        let id = model["id"].as_str()?;
        let roster = self.agents.as_ref()?.roster();
        // Send, Stop and Kuvo's tool discovery also read this header. They
        // must never launch an agent or queue behind its current model scan.
        let models = roster.find(&provider)?.agent.known_models().await.ok()?;
        models
            .models
            .iter()
            .find(|each| {
                !each.provisional && (each.id == id || each.aliases.iter().any(|alias| alias == id))
            })?
            .context
            .filter(|window| *window > 0)
    }

    /// Takes one of OpenCode's older conversations into the store before it's read or given
    /// anything, if it is one.
    async fn taken(&self, id: &str) -> io::Result<()> {
        if let Some(history) = &self.opencode {
            // The header alone can be present while the first open is still
            // saving messages. Join that conversation's import before acting.
            history.take(id).await?;
        }
        Ok(())
    }

    fn runs(&self) -> io::Result<&SessionRuns> {
        self.running
            .as_ref()
            .ok_or_else(|| io::Error::other("The coding agents aren't running here."))
    }

    /// The conversations something goes on in besides this resident's turns: an agent a holder
    /// keeps, and what one left running that still counts as work.
    async fn held(&self) -> io::Result<BTreeSet<String>> {
        let home = kuvo_store::home::Home::new(self.home.clone())?;
        let mut held = kuvo_agents::runtime::Runtime::for_home(&home).retention_held_sessions().await?;
        held.extend(kuvo_store::background::active_sessions(&self.home.join("run"), kuvo_store::now_ms_u64()));
        Ok(held)
    }

    async fn remove_idle(&self, id: &str, updated: Option<u64>, sides: BTreeMap<String, Option<u64>>,
        decided: AgentDecided) -> io::Result<Option<BTreeSet<String>>> {
        let runs = self.runs()?;
        let mut directories = BTreeMap::new();
        for one in std::iter::once(id).chain(sides.keys().map(String::as_str)) {
            if let Some(header) = self.store.read(one).await? {
                directories.insert(one.to_owned(), header.directory().map(str::to_owned));
            }
        }
        let gone = runs.delete_idle(id.to_owned(), updated, sides, self.held().await?, decided).await?;
        for one in gone.iter().flatten() {
            self.tell_deleted(one, directories.remove(one).flatten(), false);
        }
        Ok(gone)
    }

    async fn remove(&self, id: &str, moved: bool) -> io::Result<bool> {
        self.taken(id).await?;
        self.remove_taken(id, moved).await
    }

    async fn remove_taken(&self, id: &str, moved: bool) -> io::Result<bool> {
        let directory = self.store.read(id).await.ok().flatten()
            .and_then(|header| header.directory().map(str::to_owned));
        let deleted = match &self.running {
            Some(runs) if moved => runs.retire_moved(id.to_owned()).await,
            Some(runs) => runs.delete(id.to_owned()).await,
            None => {
                if let Some(agents) = &self.agents {
                    for entry in agents.roster().all() {
                        entry.agent.close_thread(id).await?;
                    }
                }
                if moved {
                    self.store.retire_moved(id).await
                } else {
                    self.store.delete_with_native(id, async {
                        if let Some(agents) = &self.agents {
                            kuvo_agents::opencode::delete_native(&self.store, agents, id).await;
                        } else if let Some(history) = &self.opencode {
                            history.delete_native(id).await;
                        }
                    }).await
                }
            }
        }?;
        if deleted {
            self.tell_deleted(id, directory, moved);
        }
        Ok(deleted)
    }

    /// A conversation is gone from here: told to the clients, and to what follows the
    /// conversations on this computer (its queue, its asks). One that only moved to another
    /// computer isn't over, so nothing here ends what it left.
    fn tell_deleted(&self, id: &str, directory: Option<String>, moved: bool) {
        let data = serde_json::json!({ "sessionID": id });
        if !moved && let Some(hub) = self.events.get() {
            hub.send(AgentEvent { session: id.to_owned(), kind: "session.deleted", data: data.clone(), sequence: None });
        }
        if let Some(feed) = self.feed() {
            feed.emit_from("session.deleted", data, directory);
        }
    }
}

/// The asks waiting now, each with when the agent first asked rather than when we read it.
fn waiting_now(pending: &std::collections::BTreeMap<AskKey, PendingAsk>) -> Vec<AgentWaiting> {
    pending
        .iter()
        .map(|(key, pending)| {
            let (id, ask) = match &pending.ask {
                Ask::Permission(permission) => (
                    key.client_id(false),
                    AgentAsk::Permission {
                        action: permission.action.clone(),
                        resources: permission.resources.clone(),
                    },
                ),
                Ask::Question(_) if pending.is_posted() => (key.client_id(true), AgentAsk::PostedQuestion),
                Ask::Question(_) => (key.client_id(true), AgentAsk::Question),
            };
            AgentWaiting {
                id,
                session: key.session.clone(),
                at: pending.at,
                ask,
            }
        })
        .collect()
}

fn no_model() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Pick a model of an agent you've connected.",
    )
}

impl Inventory {
    /// This computer's conversations. `every`: an error where one can't be read, rather than leaving
    /// it out.
    async fn rows(&self, every: bool) -> io::Result<Vec<AgentSessionRow>> {
        let active = self.running.as_ref().map(SessionRuns::running);
        let saved = if every { self.store.every_header().await? } else { self.store.headers().await? };
        let kept = saved.iter().map(|saved| saved.id().to_owned()).collect();
        let mut rows: Vec<_> = saved
            .into_iter()
            .map(|saved| {
                let running = active
                    .as_ref()
                    .is_some_and(|active| active.contains(saved.id()));
                AgentSessionRow {
                    header: saved.into_fields(),
                    running,
                }
            })
            .collect();
        // (And OpenCode's older ones, as its database has them: none of them is running.)
        if let Some(history) = &self.opencode {
            let older = if every { history.every(kept).await } else { history.listed(kept).await };
            match older {
                Ok(older) => rows.extend(older.into_iter().map(|header| AgentSessionRow {
                    header,
                    running: false,
                })),
                Err(error) if every => return Err(error),
                Err(error) => {
                    eprintln!("Kuvo could not read OpenCode's conversations: {error}")
                }
            }
        }
        Ok(rows)
    }
}

impl AgentSessionSource for Inventory {
    fn native_opencode_ids(&self) -> kuvo_engine::AgentCall<'_, BTreeSet<String>> {
        Box::pin(async {
            match &self.opencode {
                Some(history) => history.native_ids().await,
                None => Ok(BTreeSet::new()),
            }
        })
    }

    fn owns_native_opencode<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            match &self.opencode {
                Some(history) => history.owns_native(id).await,
                None => Ok(false),
            }
        })
    }

    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(self.rows(false))
    }

    fn listing(&self) -> AgentListingRead<'_> {
        Box::pin(async move {
            let active = self.running.as_ref().map(SessionRuns::running);
            let saved = self.store.listing().await?;
            let mut rows = Vec::with_capacity(saved.len());
            let mut account_names = None;
            for saved in saved.iter() {
                let mut header = Arc::clone(saved.shared_fields());
                if header.get("model").is_some_and(|model| model["providerID"] == "auto") {
                    if let Some(model) = saved.listed_model() {
                        if let Some(provider) = kuvo_engine::session_provider::model_provider(model) {
                            // A private list input, not a changed model selection.
                            Arc::make_mut(&mut header).insert("activityProvider".into(), serde_json::json!(provider));
                        }
                    }
                }
                if let Some(model) = header.get("model").filter(|model| model["providerID"] != "auto") {
                    if kuvo_engine::session_provider::model_provider(model).is_none() {
                        let names = account_names.get_or_insert_with(|| kuvo_engine::session_provider::kept_account_names(&self.home));
                        if let Some(provider) = kuvo_engine::session_provider::resolve_session_provider(
                            None, None, model["providerID"].as_str().and_then(|id| names.get(id)).map(String::as_str),
                        ) {
                            Arc::make_mut(&mut header).insert("activityProvider".into(), Value::String(provider));
                        }
                    }
                }
                rows.push(AgentListedRow {
                    header,
                    running: active.as_ref().is_some_and(|active| active.contains(saved.id())),
                });
            }
            // (And OpenCode's older ones the store doesn't have, read again only once its
            // database is written: none of them runs.)
            if let Some(history) = &self.opencode {
                match history.all().await {
                    Ok(older) => rows.extend(
                        older
                            .iter()
                            .filter(|header| {
                                header.get("id").and_then(Value::as_str).is_some_and(|id| {
                                    saved.binary_search_by(|saved| saved.id().cmp(id)).is_err()
                                })
                            })
                            .map(|header| AgentListedRow { header: Arc::clone(header), running: false }),
                    ),
                    Err(error) => {
                        eprintln!("Kuvo could not read OpenCode's conversations: {error}")
                    }
                }
            }
            Ok(rows)
        })
    }

    fn worktree_inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async move {
            let mut rows = self.rows(true).await?;
            // A holder may outlive a resident whose native runtime could not
            // recover the turn. Do not treat the missing runtime as idle.
            let home = kuvo_store::home::Home::new(self.home.clone())?;
            let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
            let mut held = runtime.held_sessions().await?;
            for row in &mut rows {
                if row
                    .header
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| held.remove(id))
                {
                    row.running = true;
                }
            }
            if !held.is_empty() {
                return Err(io::Error::other(
                    "A held coding-agent conversation couldn't be read.",
                ));
            }
            Ok(rows)
        })
    }

    fn prepare_archive<'a>(&'a self, id: &'a str) -> AgentCall<'a, ()> {
        Box::pin(self.taken(id))
    }

    fn archive_idle<'a>(&'a self, id: &'a str, activity: u64, descendants: BTreeSet<String>,
        patch: AgentSessionPatch, external_waiting: Arc<dyn Fn() -> bool + Send + Sync>) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let held = self.held().await?;
            let saved = self.runs()?.archive_idle(id.to_owned(), activity, descendants, held,
                SessionPatch { title: patch.title, permissions: patch.permissions, metadata: patch.metadata }, external_waiting).await?;
            if let (Some(saved), Some(feed)) = (&saved, self.feed()) {
                feed.emit_from("session.metadata.updated", serde_json::json!({"sessionID":id}),
                    saved.get("location").and_then(|location| location["directory"].as_str()).map(str::to_owned));
            }
            Ok(saved)
        })
    }

    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        self.running.as_ref().map(SessionRuns::changes)
    }

    fn active_turns(&self) -> AgentCall<'_, BTreeSet<String>> {
        Box::pin(async move {
            let mut active = self.runs()?.active_turns().await?;
            let home = kuvo_store::home::Home::new(self.home.clone())?;
            active.extend(kuvo_agents::runtime::Runtime::for_home(&home).retention_held_sessions().await?);
            Ok(active)
        })
    }

    fn message_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.store.message_changes())
    }

    fn is_engine_tool_session(&self, record: &Value) -> bool {
        record
            .get("contextModel")
            .or_else(|| record.get("model"))
            .and_then(|model| model["providerID"].as_str())
            .and_then(Provider::of_model)
            .is_some_and(|provider| provider.kind == kuvo_agents::accounts::AgentKind::OpenCode)
    }

    fn approve_queue_tool<'a>(
        &'a self,
        session: &'a str,
        caller: &'a str,
        name: &'a str,
        writing: bool,
        call: Option<&'a str>,
        ask: Option<&'a str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.runs()?.approve_queue_tool(session, caller, name, writing, call, ask, cancel).await
        })
    }

    fn approve_own_tool<'a>(
        &'a self,
        session: &'a str,
        caller: &'a str,
        name: &'a str,
        call: Option<&'a str>,
        ask: Option<&'a str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.runs()?.approve_own_tool(session, caller, name, call, ask, cancel).await
        })
    }

    fn approve_resource<'a>(
        &'a self,
        session: &'a str,
        caller: &'a str,
        action: &'a str,
        names: Vec<String>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.runs()?.approve_resource(session, caller, action, names, cancel).await
        })
    }

    fn approve_command<'a>(
        &'a self,
        session: &'a str,
        caller: &'a str,
        command: &'a str,
        folder: Option<&'a str>,
        outside: Option<&'a str>,
        call: Option<&'a str>,
        ask: Option<&'a str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.runs()?
                .approve_command(session, caller, command, folder, outside, call, ask, cancel)
                .await
        })
    }

    fn waiting_in(&self, session: &str) -> bool {
        self.running.as_ref().is_some_and(|runs| {
            runs.asks().pending().borrow().keys().any(|key| key.session == session)
        })
    }

    fn waiting(&self) -> Option<watch::Receiver<Arc<Vec<AgentWaiting>>>> {
        let mut pending = self.running.as_ref()?.asks().pending();
        let (tell, waiting) = watch::channel(Arc::new(waiting_now(&pending.borrow_and_update())));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = pending.changed() => if changed.is_err() { return; },
                    () = tell.closed() => return,
                }
                let next = waiting_now(&pending.borrow_and_update());
                tell.send_if_modified(|current| {
                    let changed = **current != next;
                    if changed {
                        *current = Arc::new(next);
                    }
                    changed
                });
            }
        });
        Some(waiting)
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let Some(saved) = self.store.read(id).await? else {
                // (One of OpenCode's older ones, as its database has it, until it's opened.)
                return match &self.opencode {
                    Some(history) => history.header(id).await,
                    None => Ok(None),
                };
            };
            let mut fields = saved.into_fields();
            if fields.get("model").is_some_and(|model| model["providerID"] == "auto")
                && let Some(runs) = &self.running
            {
                runs.resolve_legacy_model(id).await?;
                if let Some(migrated) = self.store.read(id).await? {
                    fields = migrated.into_fields();
                }
            }
            // How much its model holds, as its agent's list says, until a turn says.
            if !fields.contains_key("contextWindow")
                && let Some(window) = self.listed_window(&fields).await
            {
                // Show it now. If the agent doesn't report its own, keep it with the outcome.
                self.store.remember_listed_window(id, &fields, window);
                fields.insert("contextWindow".into(), window.into());
                if let Some(context) = fields.get_mut("context").and_then(Value::as_object_mut) {
                    context.entry("window").or_insert(window.into());
                }
            }
            Ok(Some(session_view::for_clients(
                fields,
                &self.home,
                |kind| self.summarizes(kind),
            )))
        })
    }

    fn plan_limit_context<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<PlanLimitContext>> {
        Box::pin(async move {
            let header = match self.store.read(id).await? {
                Some(saved) => Some(saved.into_fields()),
                None => match &self.opencode {
                    Some(history) => history.header(id).await?,
                    None => None,
                },
            };
            Ok(header.as_ref().and_then(PlanLimitContext::from_header))
        })
    }

    fn can_move_project(&self, header: &Map<String, Value>) -> bool {
        kuvo_agents::session_store::can_move_project(header)
    }

    fn recover_project<'a>(&'a self,id:&'a str,from:&'a str,to:&'a str)->AgentCall<'a,()>{
        Box::pin(async move{
            self.taken(id).await?;
            let runtime=kuvo_agents::runtime::Runtime::for_home(&kuvo_store::home::Home::new(self.home.clone())?);
            if runtime.held_sessions().await?.contains(id){return Err(io::ErrorKind::WouldBlock.into())}
            match &self.running {
                Some(runs)=>runs.place_project(id.into(),to.into(),Vec::new(),Some(from.into())).await?,
                None=>self.store.place_project(id,to.into(),Vec::new(),Some(from.into())).await?,
            }.ok_or(io::ErrorKind::NotFound)?;
            Ok(())
        })
    }

    fn move_project<'a>(&'a self, id: &'a str, directory: &'a str, folders: Vec<String>)
        -> AgentCall<'a, Option<Map<String, Value>>>
    {
        Box::pin(async move {
            self.taken(id).await?;
            let runtime = kuvo_agents::runtime::Runtime::for_home(
                &kuvo_store::home::Home::new(self.home.clone())?);
            if runtime.held_sessions().await?.contains(id) {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "Wait until the conversation has finished working."));
            }
            let info = match &self.running {
                Some(runs) => runs.move_project(id.to_owned(), directory.to_owned(), folders).await?,
                None => self.store.move_project(id, directory.to_owned(), folders).await?,
            };
            Ok(info.map(|header| {
                session_view::for_clients(header, &self.home, |kind| self.summarizes(kind))
            }))
        })
    }

    fn prepare_move<'a>(&'a self, id: &'a str) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.taken(id).await?;
            let Some(history) = &self.opencode else {
                return Ok(());
            };
            let headers = self.store.headers().await?;
            let Some(root) = headers.iter().find(|header| header.id() == id) else {
                return Err(io::ErrorKind::NotFound.into());
            };
            // COMPAT(2027-03-11): Legacy children only belong to an OpenCode conversation. Do not read its database
            // on a move of another agent's portable conversation.
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            let fields = Value::Object(
                self.store
                    .read(root.id())
                    .await?
                    .ok_or(io::ErrorKind::NotFound)?
                    .into_fields(),
            );
            if !fields["model"]["providerID"]
                .as_str()
                .and_then(Provider::of_model)
                .is_some_and(|provider| provider.kind == kuvo_agents::accounts::AgentKind::OpenCode)
            {
                return Ok(());
            }
            let kept = headers
                .iter()
                .map(|header| header.id().to_owned())
                .collect();
            let mut children = headers
                .into_iter()
                .filter_map(|header| {
                    Some((header.parent()?.to_owned(), header.id().to_owned(), false))
                })
                .collect::<Vec<_>>();
            for header in history.listed(kept).await? {
                if let (Some(parent), Some(id)) =
                    (header.get("parentID").and_then(Value::as_str), header.get("id").and_then(Value::as_str))
                {
                    children.push((parent.to_owned(), id.to_owned(), true));
                }
            }
            let mut known = BTreeSet::from([id.to_owned()]);
            let mut pending = std::collections::VecDeque::from([id.to_owned()]);
            while let Some(parent) = pending.pop_front() {
                for (_, child, take) in children.iter().filter(|(from, _, _)| from == &parent) {
                    if known.insert(child.clone()) {
                        if *take && !history.take(child).await? {
                            return Err(io::ErrorKind::NotFound.into());
                        }
                        pending.push_back(child.clone());
                    }
                }
            }
            Ok(())
        })
    }

    fn update<'a>(
        &'a self,
        id: &'a str,
        patch: AgentSessionPatch,
    ) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            self.taken(id).await?;
            let AgentSessionPatch {
                title,
                permissions,
                metadata,
            } = patch;
            let told = (title.clone(), metadata.is_some());
            let saved = self
                .store
                .update(
                    id,
                    SessionPatch {
                        title,
                        permissions,
                        metadata,
                    },
                )
                .await?;
            // Said on the agents' feed, as the bridge says it: renamed, its notes changed.
            if let (Some(saved), Some(feed)) = (&saved, self.feed()) {
                let directory = saved
                    .get("location")
                    .and_then(|location| location["directory"].as_str())
                    .map(str::to_owned);
                if let Some(title) = told.0 {
                    feed.emit_from(
                        "session.renamed",
                        serde_json::json!({ "sessionID": id, "title": title }),
                        directory.clone(),
                    );
                }
                if told.1 {
                    feed.emit_from(
                        "session.metadata.updated",
                        serde_json::json!({ "sessionID": id }),
                        directory,
                    );
                }
            }
            Ok(saved)
        })
    }

    fn view<'a>(&'a self, id: &'a str, idle: Option<u64>) -> AgentCall<'a, Option<bool>> {
        Box::pin(async move {
            // Older OpenCode conversations, including children, are listed before they are
            // taken into the portable store. A read can arrive before their transcript opens.
            self.taken(id).await?;
            let viewed = self.store.view(id, idle).await?;
            let Viewed::Read { idle } = viewed else {
                return Ok((viewed == Viewed::Unchanged).then_some(false));
            };
            // Told to every client, as the bridge tells it.
            if let Some(feed) = self.feed() {
                let directory = self.store.read(id).await.ok().flatten();
                let directory = directory.and_then(|header| header.directory().map(str::to_owned));
                feed.emit_from(
                    "session.viewed",
                    serde_json::json!({ "sessionID": id, "idle": idle }),
                    directory,
                );
            }
            Ok(Some(true))
        })
    }

    fn delete<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(self.remove(id, false))
    }

    fn menu_work<'a>(&'a self, id: &'a str) -> AgentCall<'a, kuvo_protocol::session_menu::Work> {
        Box::pin(async move {
            match &self.running {
                Some(runs) => runs.menu_work(id).await,
                None => self.store.menu_work(id, None).await,
            }
        })
    }

    fn delete_menu<'a>(&'a self, id: &'a str, read: BTreeMap<String, kuvo_protocol::session_menu::Read>,
        decided: AgentDecided) -> AgentCall<'a, Option<BTreeSet<String>>> {
        Box::pin(async move {
            let sides: Vec<_> = read.keys().filter(|key| key.as_str() != id).cloned().collect();
            if let Some(runs) = &self.running {
                if !runs.reserve_menu_delete(id.to_owned(), read, decided).await? {
                    return Ok(None);
                }
            } else {
                // Without the agent service the engine already holds the
                // conversations and their queues. Check the saved input too.
                if !read.contains_key(id) || !self.store.side_ids(id).await?.iter().eq(&sides) {
                    return Ok(None);
                }
                for (one, seen) in read {
                    if !self.store.as_seen(&one, &seen, None).await? { return Ok(None); }
                }
                decided(true);
            }
            let mut gone = BTreeSet::new();
            for side in sides {
                match self.remove_taken(&side, false).await {
                    Ok(true) => { gone.insert(side); }
                    Ok(false) => {}
                    Err(error) => eprintln!("Kuvo could not delete side chat {side} with its conversation: {error}"),
                }
            }
            if self.remove_taken(id, false).await? { gone.insert(id.to_owned()); }
            Ok(Some(gone))
        })
    }

    fn delete_idle<'a>(&'a self, id: &'a str, updated: Option<u64>, sides: BTreeMap<String, Option<u64>>,
        decided: AgentDecided) -> AgentCall<'a, Option<BTreeSet<String>>> {
        Box::pin(self.remove_idle(id, updated, sides, decided))
    }

    fn confirm_deleted<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(self.store.confirm_absent(id))
    }

    fn retire_moved<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(self.remove(id, true))
    }

    fn create(&self, new: NewAgentSession) -> AgentCall<'_, Map<String, Value>> {
        Box::pin(async move {
            let waiting = new.model.is_null()
                && new.metadata.get("kuvo").is_some_and(|kuvo| kuvo["waitsForModel"] == true);
            if !waiting {
                let provider = new.model["providerID"].as_str().ok_or_else(no_model)?;
                let agents = self.agents.as_ref().ok_or_else(no_model)?;
                if new.model["id"].as_str().is_none_or(str::is_empty)
                    || !Provider::of_model(provider)
                        .is_some_and(|provider| agents.roster().find(&provider).is_some())
                {
                    return Err(no_model());
                }
            }
            let NewAgentSession {
                id,
                directory,
                agent,
                model,
                title,
                permissions,
                metadata,
            } = new;
            let session = self
                .store
                .begin(NewSession {
                    id,
                    directory,
                    agent,
                    model,
                    title,
                    permissions,
                    metadata,
                })
                .await?;
            if let Some(feed) = self.feed() {
                let directory = session
                    .get("location")
                    .and_then(|location| location["directory"].as_str())
                    .map(str::to_owned);
                let id = session.get("id").cloned().unwrap_or_default();
                feed.emit_from(
                    "session.created",
                    serde_json::json!({ "sessionID": id, "session": session }),
                    directory,
                );
            }
            Ok(session)
        })
    }

    fn create_with_history(&self, new: NewAgentSession, rows: Vec<Value>) -> AgentCall<'_, Map<String, Value>> {
        Box::pin(async move {
            let id = new.id.clone();
            let session = self.create(new).await?;
            // (A conversation whose history can't be written is let go, not left empty.)
            match self.store.write_messages(&id, rows).await {
                Ok(true) => Ok(session),
                Ok(false) => {
                    let _ = self.store.delete(&id).await;
                    Err(io::ErrorKind::NotFound.into())
                }
                Err(error) => {
                    let _ = self.store.delete(&id).await;
                    Err(error)
                }
            }
        })
    }

    fn create_primary<'a>(&'a self, new: NewAgentSession, greeting: &'a str) -> AgentCall<'a, Map<String, Value>> {
        Box::pin(async move {
            let id = new.id.clone();
            let session = self.store.begin_primary(NewSession {
                id: new.id, directory: new.directory, agent: new.agent, model: new.model,
                title: new.title, permissions: new.permissions, metadata: new.metadata,
            }).await?;
            let now = session["time"]["created"].clone();
            let message = format!("msg_{}", id.trim_start_matches("ses_"));
            let row = serde_json::json!({
                "id": message, "type": "assistant", "agent": "build",
                "time": {"created": now, "completed": now},
                "content": [{"type": "text", "text": greeting}],
                "finish": "stop"
            });
            if !self.store.write_messages(&id, vec![row]).await? {
                return Err(io::ErrorKind::NotFound.into());
            }
            Ok(session)
        })
    }

    fn prompt<'a>(&'a self, id: &'a str, prompt: AgentPrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.taken(id).await?;
            let runs = self
                .running
                .as_ref()
                .ok_or_else(|| io::Error::other("The coding agents aren't running here."))?;
            let AgentPrompt {
                id: message,
                text,
                metadata,
            } = prompt;
            let mut input = Input::new(message, text, Vec::new(), Delivery::Steer);
            input.metadata = metadata;
            runs.prompt(id.to_owned(), input, None).await
        })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            if let Some(runs) = &self.running {
                return runs.listed(id).await;
            }
            Ok(self
                .store
                .line(id)
                .await?
                .map(|line| line.iter().map(|input| input.listed(id)).collect()))
        })
    }

    fn confirm_line<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.runs()?.confirm_prompt(id.to_owned(), message.to_owned()).await
        })
    }

    fn put_in_line<'a>(&'a self, id: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.taken(id).await?;
            let runs = self.runs()?;
            let AgentLinePrompt {
                id: message,
                text,
                files,
                queue,
                send_now,
                metadata,
            } = prompt;
            let delivery = if queue {
                Delivery::Queue
            } else {
                Delivery::Steer
            };
            let mut input = Input::new(message, text, files, delivery);
            input.metadata = metadata;
            input.send_now = send_now;
            runs.prompt(id.to_owned(), input, None).await
        })
    }

    fn synthetic<'a>(
        &'a self,
        id: &'a str,
        text: String,
        description: Option<String>,
    ) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.taken(id).await?;
            self.runs()?
                .synthetic(id.to_owned(), text, description)
                .await
        })
    }

    fn set_instruction<'a>(
        &'a self,
        id: &'a str,
        key: &'a str,
        text: Option<String>,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.taken(id).await?;
            self.store.set_instruction(id, key, text).await
        })
    }

    fn instructions<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { self.store.kuvo_instructions(id).await })
    }

    fn select_model<'a>(&'a self, id: &'a str, model: Value) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.taken(id).await?;
            Ok(Inventory::select_model(self, id, model, None).await?.is_some())
        })
    }

    fn switch_model<'a>(&'a self, id: &'a str, model: Value, said: Option<String>) -> AgentCall<'a, Option<Option<kuvo_engine::SwitchWaits>>> {
        use kuvo_agents::session_runs::SwitchWaits as Waits;
        use kuvo_engine::SwitchWaits;
        Box::pin(async move {
            self.taken(id).await?;
            let Some(turn) = Inventory::switch_model(self, id, model, said).await? else {
                return Ok(None);
            };
            let Some(turn) = turn else { return Ok(Some(None)) };
            Ok(Some(Some(match turn.waits().await {
                Waits::Step => SwitchWaits::Step,
                Waits::Answer => SwitchWaits::Answer,
                Waits::Summary => SwitchWaits::Summary,
                Waits::Subagents(count) => SwitchWaits::Subagents(count),
                Waits::LeftRunning => SwitchWaits::LeftRunning,
                Waits::Turn => SwitchWaits::Turn,
                Waits::Nothing => SwitchWaits::Nothing,
            })))
        })
    }

    fn set_delivery<'a>(&'a self, id: &'a str, item: &'a str, queue: bool) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.taken(id).await?;
            let delivery = if queue {
                Delivery::Queue
            } else {
                Delivery::Steer
            };
            self.runs()?
                .set_delivery(id.to_owned(), item.to_owned(), delivery, false)
                .await
        })
    }

    fn advance_line<'a>(&'a self, id: &'a str, item: &'a str, now: bool, retry: bool) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.runs()?
                .advance_line_retry(id.to_owned(), item.to_owned(), now, retry)
                .await
        })
    }

    fn stop_and_send<'a>(&'a self, id: &'a str, item: &'a str, offer: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { self.runs()?.stop_and_send(id.to_owned(), item.to_owned(), offer.to_owned()).await })
    }

    fn take_back<'a>(&'a self, id: &'a str, item: &'a str) -> AgentCall<'a, AgentTakeBack> {
        Box::pin(async move {
            self.taken(id).await?;
            Ok(
                match self
                    .runs()?
                    .cancel_input(id.to_owned(), item.to_owned(), false)
                    .await?
                {
                    Cancelled::Removed => AgentTakeBack::Removed,
                    Cancelled::Missing => AgentTakeBack::Missing,
                    Cancelled::Busy => AgentTakeBack::Busy,
                },
            )
        })
    }

    fn edit_waiting<'a>(
        &'a self,
        id: &'a str,
        item: &'a str,
        edit: AgentLineEdit,
    ) -> AgentCall<'a, AgentEdit> {
        Box::pin(async move {
            self.taken(id).await?;
            let AgentLineEdit { revision, text, files, metadata } = edit;
            let edit = LineEdit { revision, text, files, metadata };
            Ok(
                match self.runs()?.edit_input(id.to_owned(), item.to_owned(), edit).await? {
                    Edited::Changed(revision) => AgentEdit::Changed(revision),
                    Edited::Missing => AgentEdit::Missing,
                    Edited::Busy => AgentEdit::Busy,
                    Edited::Stale(revision) => AgentEdit::Stale(revision),
                },
            )
        })
    }

    fn edit_hold<'a>(&'a self, id: &'a str, item: &'a str, hold: bool) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.taken(id).await?;
            self.runs()?.edit_hold(id.to_owned(), item.to_owned(), hold).await
        })
    }

    fn renew_edit<'a>(&'a self, id: &'a str, item: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.taken(id).await?;
            self.runs()?.renew_edit(id.to_owned(), item.to_owned()).await
        })
    }

    fn interrupt<'a>(&'a self, id: &'a str, resume: bool) -> AgentCall<'a, bool> {
        Box::pin(async move { self.runs()?.interrupt_and(id.to_owned(), resume).await })
    }

    fn interrupt_turns<'a>(&'a self, id: &'a str, turns: Vec<String>) -> AgentCall<'a, bool> {
        Box::pin(async move { self.runs()?.interrupt_turns(id.to_owned(), turns).await })
    }

    fn message_created<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, Option<u64>> {
        Box::pin(self.store.message_created(id, message))
    }

    fn current_turn<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<String>> {
        Box::pin(async move { self.runs()?.current_turn(id.to_owned()).await })
    }

    fn starting_job<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.store.starting_job(&self.home, id, message).await) })
    }

    fn asks<'a>(&'a self, id: &'a str) -> AgentCall<'a, (Vec<Value>, Vec<Value>)> {
        Box::pin(async move {
            let runs = self.runs()?;
            runs.asks().restored().await?;
            let mut permissions = super::asks::cards(runs, id, false);
            super::asks::with_sources(&self.store, id, &mut permissions).await;
            Ok((permissions, super::asks::cards(runs, id, true)))
        })
    }

    fn asking(&self) -> AgentCall<'_, Option<BTreeSet<String>>> {
        Box::pin(async move {
            let asks = self.runs()?.asks();
            asks.restored().await?;
            let pending = asks.pending();
            let asking = pending.borrow().keys().map(|key| key.session.clone()).collect();
            Ok(Some(asking))
        })
    }

    fn answer_ask<'a>(&'a self, id: &'a str, ask: &'a str, body: Value) -> AgentCall<'a, ()> {
        Box::pin(async move { super::asks::answer(self.runs()?, id, ask, &body).await })
    }

    fn compact<'a>(&'a self, id: &'a str) -> AgentCall<'a, &'static str> {
        Box::pin(async move { Ok(self.runs()?.compact(id.to_owned()).await?.as_str()) })
    }

    fn takes_steers<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            let session = self.session(id).await?.ok_or(io::ErrorKind::NotFound)?;
            // (While a call of Kuvo's own waits for the person, what they write is its answer.)
            Ok(self.store.person_waits().holds(id) || self.runs()?.takes_steers(session.get("model").unwrap_or(&Value::Null)))
        })
    }

    fn has_message<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.taken(id).await?;
            self.store.has_message(id, message).await
        })
    }

    fn keep_line<'a>(&'a self, id: &'a str, message: &'a str, text: String, metadata: Option<Value>) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.taken(id).await?;
            if self.store.has_message(id, message).await? {
                return Ok(true);
            }
            let at = u64::try_from(kuvo_store::now_ms()).unwrap_or_default();
            // Plain system lines are visible in the conversation. Synthetic
            // records without a card are only meant for the agent.
            let Some(metadata) = metadata else {
                let row = serde_json::json!({ "type": "system", "id": message, "time": { "created": at }, "text": text });
                return self.store.write_messages(id, vec![row]).await;
            };
            let row = serde_json::json!({ "type": "synthetic", "id": message, "time": { "created": at }, "text": text, "metadata": metadata });
            if !self.store.write_messages(id, vec![row]).await? {
                return Ok(false);
            }
            if let Some(feed) = self.feed() {
                let directory = self.store.read(id).await?.and_then(|header| header.directory().map(str::to_owned));
                feed.emit_from(
                    "session.synthetic",
                    serde_json::json!({ "sessionID": id, "text": text, "metadata": metadata }),
                    directory,
                );
            }
            Ok(true)
        })
    }

    fn mark_row<'a>(
        &'a self,
        id: &'a str,
        row: &'a str,
        key: &'a str,
        mark: Value,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.taken(id).await?;
            let Some(directory) = self.store.mark_row(id, row, key, mark).await? else {
                return Ok(false);
            };
            // (Its clients read the row again.)
            if let Some(feed) = self.feed() {
                feed.emit_from(
                    "session.message.updated",
                    serde_json::json!({ "sessionID": id, "messageID": row }),
                    directory,
                );
            }
            Ok(true)
        })
    }

    fn message<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, Option<Value>> {
        Box::pin(async move { self.store.message(id, message).await })
    }

    fn recent<'a>(&'a self, id: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move {
            self.taken(id).await?;
            self.runs()?.recent(id, limit).await
        })
    }

    fn after<'a>(&'a self, id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move {
            let page = self
                .store
                .message_page(id, Some(message.to_owned()), limit, MessageOrder::OldestFirst)
                .await?;
            Ok(page.map(|page| page.messages).unwrap_or_default())
        })
    }

    fn before<'a>(&'a self, id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            let page = self
                .store
                .message_page(id, Some(message.to_owned()), limit, MessageOrder::NewestFirst)
                .await?;
            Ok(page.map(|page| page.messages))
        })
    }

    fn rewrites(&self, id: &str) -> Option<u64> {
        self.store.rewrites(id)
    }

    fn transcript<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            let page = self
                .store
                .message_page(id, None, u32::MAX, MessageOrder::OldestFirst)
                .await?;
            if let Some(page) = page {
                return Ok(Some(page.messages));
            }
            // (One of OpenCode's older ones, not yet opened: read where OpenCode keeps it.)
            match &self.opencode {
                Some(history) => history.transcript(id).await,
                None => Ok(None),
            }
        })
    }

    fn use_line_gate(&self, gate: kuvo_engine::LineGate) {
        if let Some(runs) = &self.running {
            runs.use_line_gate(gate);
        }
    }

    fn use_part_gate(&self, gate: kuvo_engine::PartGate) {
        if let Some(runs) = &self.running {
            runs.use_part_gate(gate);
        }
    }

    fn look_again<'a>(&'a self, id: Option<&'a str>) -> AgentCall<'a, ()> {
        Box::pin(async move { self.runs()?.look_again(id).await })
    }

    fn waiting_since<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, Option<u64>> {
        Box::pin(self.store.waiting_since(id, message))
    }

    fn use_folders(&self, folders: kuvo_store::folders::Folders) {
        if let Some(runs) = &self.running {
            runs.use_folders(folders);
        }
    }

    fn go_on<'a>(&'a self, id: &'a str, goes: bool) -> AgentCall<'a, bool> {
        Box::pin(async move { self.runs()?.go_on(id, goes).await })
    }

    fn visit_messages<'a>(&'a self, id: &'a str, quiet: bool, visit: kuvo_engine::MessageVisitor) -> AgentCall<'a, Option<()>> {
        Box::pin(async move {
            let visit = Arc::new(std::sync::Mutex::new(visit));
            let each = || {
                let visit = visit.clone();
                move |message| visit.lock().expect("message visitor")(message)
            };
            if self.store.visit_messages(id, quiet, each()).await?.is_some() {
                return Ok(Some(()));
            }
            let Some(history) = &self.opencode else { return Ok(None) };
            history.visit_transcript(id, quiet, each()).await
        })
    }

    fn scan_messages<'a>(&'a self, id: &'a str, scanned: kuvo_engine::Scanned, scan: Arc<dyn kuvo_engine::MessageScan>) -> AgentCall<'a, Option<()>> {
        Box::pin(async move { self.store.scan_messages(id, scanned, scan).await })
    }

    fn line_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.store.line_changes())
    }

    fn events(&self) -> Option<AgentEvents> {
        let runs = self.running.as_ref()?;
        let hub = self.events.get_or_init(|| feed_events(runs, self.store.clone()));
        Some(hub.subscribe())
    }

    fn stop_background<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            match &self.running {
                Some(runs) => runs.stop_background(id.to_owned()).await,
                None => Ok(self.store.read(id).await?.is_some()),
            }
        })
    }

    fn left_running<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Value>> {
        Box::pin(async move {
            let work = self.store.background().left_running(id);
            work.map(serde_json::to_value).transpose().map_err(io::Error::other)
        })
    }

    fn all_left_running(&self) -> AgentCall<'_, BTreeMap<String, Value>> {
        Box::pin(async move {
            let all = self.store.background().all_left_running();
            all.into_iter().map(|(id, work)| Ok((id, serde_json::to_value(work).map_err(io::Error::other)?))).collect()
        })
    }

    fn completion_waits(&self, id: &str) -> bool {
        self.store.background().completion_waits(id)
    }

    fn left_running_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.store.background().changes())
    }

    fn stop_if_waiting<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            let Some(runs) = &self.running else {
                return Ok(false);
            };
            let waiting = runs
                .asks()
                .pending()
                .borrow()
                .keys()
                .any(|AskKey { session, .. }| session == id);
            if waiting {
                runs.interrupt(id.to_owned()).await?;
            }
            Ok(waiting)
        })
    }
}

/// How many rows one page looks through at most, for as many as it's asked for that are to show.
const READ_ON: usize = 2_000;

pub(crate) fn register(
    sessions: SessionStore,
    opencode: Option<OpenCodeHistory>,
    engine: kuvo_engine::Engine,
    routes: &mut Registry,
) {
    let stops = engine
        .agent_source()
        .expect("agent-session source attached");
    routes.register::<stop_background::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let sessions = stops.clone();
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_decode_str(given)
                .decode_utf8()
                .map_err(|_| missing(given))?;
            let stopped = sessions.stop_background(&id).await.map_err(|error| {
                eprintln!("Kuvo could not stop what {id} left running: {error}");
                Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "What it left running couldn't be stopped. Try again in a moment.",
                )
            })?;
            if !stopped {
                return Err(missing(&id));
            }
            Ok(RouteReply::json::<200>(stop_background::Status200 {}))
        }
    });
    let commands = sessions.background().clone();
    routes.register::<stop_command::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let commands = commands.clone();
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_decode_str(given)
                .decode_utf8()
                .map_err(|_| no_command())?;
            if !commands.stop(&id).await {
                return Err(no_command());
            }
            Ok(RouteReply::json::<200>(stop_command::Status200 {}))
        }
    });
    routes.register::<transcript::Spec, _, _>(Access::Any, move |call| {
        let (sessions, opencode, engine) = (sessions.clone(), opencode.clone(), engine.clone());
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_decode_str(given)
                .decode_utf8()
                .map_err(|_| missing(given))?;
            let query = TranscriptQuery::parse(&call.request.path);
            // (One of OpenCode's older ones is taken in the first time it's read.)
            if let Some(history) = &opencode
                && let Err(error) = history.take(&id).await
            {
                eprintln!("Kuvo could not read OpenCode's conversation {id}: {error}");
                return Err(Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The conversation couldn't be read. Try again in a moment.",
                ));
            }
            if let Some(words) = &query.find {
                return find(&engine, &id, words, &query).await;
            }
            let first_page = query.after.is_none() && query.around.is_none();
            let pages = Pages { sessions: &sessions, engine: &engine, id: &id,
                folded: super::rows::output::requested(&call.request.path) };
            let (data, after, later) = match &query.around {
                Some(message) => pages.around(message, query.limit).await?,
                None => {
                    let (data, after) = pages.read(query.after.clone(), query.limit, query.order).await?;
                    (data, after, None)
                }
            };
            let next = after.map(|last| {
                let order = &query.cursor_order;
                match query.filter.filter(|filter| !filter.is_empty()) {
                    Some(filter) => format!("{order}:{last}:{filter}"),
                    None => format!("{order}:{last}"),
                }
            });
            // (A conversation in a project put here from another computer says how that is, on
            // its first page.)
            let project = match first_page {
                true => {
                    let local = matches!(call.request.caller.transport(), kuvo_server::Transport::Http { .. });
                    engine.session_project(&id, local).await.and_then(|project| serde_json::from_value(project).ok())
                }
                false => None,
            };
            Ok(RouteReply::json::<200>(transcript::Status200 {
                data,
                cursor: Cursor { more: next.is_some().then_some(true), next, later: later.map(|last| format!("asc:{last}")) },
                project,
                found: None,
            }))
        }
    });
}

fn unread(id: &str, error: &std::io::Error) -> Refusal {
    eprintln!("Kuvo could not read the coding-agent transcript {id}: {error}");
    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The conversation couldn't be read. Try again in a moment.")
}

/// Where a conversation says `words`, as its page answers it.
async fn find(engine: &kuvo_engine::Engine, id: &str, words: &str, query: &TranscriptQuery) -> Result<RouteReply<transcript::Spec>, Refusal> {
    let finding = kuvo_engine::Finding { by: query.by.clone(), from: query.from };
    let found = match kuvo_words::find::Words::new(words) {
        Some(words) => engine.find_in(id, words, finding).await.map_err(|error| match error.kind() {
            std::io::ErrorKind::Interrupted => Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()),
            _ => unread(id, &error),
        })?.ok_or_else(|| missing(id))?,
        None => kuvo_engine::Found::default(),
    };
    Ok(RouteReply::json::<200>(transcript::Status200 {
        data: Vec::new(),
        cursor: Cursor { more: None, next: None, later: None },
        project: None,
        found: Some(FoundWords {
            matches: found.matches.into(),
            messages: found.messages.into(),
            from: found.from.into(),
            newer: found.newer.into(),
            places: found.places.into_iter().map(|place| FoundPlace { id: place.id.into(), count: place.count.into() }).collect(),
        }),
    }))
}

/// A conversation's rows, a page at a time, as clients are shown them.
struct Pages<'a> {
    folded: bool,
    sessions: &'a SessionStore,
    engine: &'a kuvo_engine::Engine,
    id: &'a str,
}

impl Pages<'_> {
    /// The rows after row `after` in `order`, and the last one read, where there's more. (A bot's
    /// page holds what's for the person: read on past its quiet work, so there is something on it.)
    async fn read(&self, mut after: Option<String>, limit: u32, order: MessageOrder) -> Result<(Vec<Value>, Option<String>), Refusal> {
        let (mut data, mut read) = (Vec::<Value>::new(), 0);
        // A screen of 100 folded steps. An older reader also needs room for
        // the text of each result. Always let one indivisible row through.
        let mut room = if self.folded { 100 * 4096 } else { 100 * (30_000 + 4096) };
        loop {
            let mut page = self
                .sessions
                .conversation_page(self.id, after, limit, order)
                .await
                .map_err(|error| unread(self.id, &error))?
                .ok_or_else(|| missing(self.id))?;
            after = page.messages.last().filter(|_| page.more).and_then(|last| last["id"].as_str()).map(str::to_owned);
            read += page.messages.len();
            // A steered message's provisional row holds its place for its answer but isn't
            // shown as sent until the agent takes it.
            page.messages.retain(|message| {
                message.pointer("/metadata/kuvo/steerPending").and_then(Value::as_bool) != Some(true)
            });
            self.sessions
                .mark_editable(self.id, &mut page.messages, order)
                .await;
            let rows = page.messages.len();
            let shown = self.engine.shown_page(self.id, page.messages).await;
            let whole = shown.len() == rows;
            for mut row in shown {
                if self.folded {
                    for part in row.get_mut("content").and_then(Value::as_array_mut).into_iter().flatten() {
                        super::rows::output::fold(part);
                    }
                }
                let size = row.to_string().len() + 1;
                if (size > room || data.len() >= limit as usize)
                    && let Some(last) = data.last().and_then(|row| row["id"].as_str()).map(str::to_owned)
                {
                    return Ok((data, Some(last)));
                }
                room = room.saturating_sub(size);
                data.push(row);
            }
            if whole || after.is_none() || data.len() >= limit as usize || read >= READ_ON {
                return Ok((data, after));
            }
        }
    }

    /// The rows round `message`, newest first, and where to read on from each way; none where the
    /// conversation hasn't it (any more).
    async fn around(&self, message: &str, limit: u32) -> Result<(Vec<Value>, Option<String>, Option<String>), Refusal> {
        let there = self.sessions.has_message(self.id, message).await.map_err(|error| unread(self.id, &error))?;
        if !there {
            return Ok((Vec::new(), None, None));
        }
        let half = (limit / 2).max(1);
        // (From the row before it on, so it's among them.)
        let before = self
            .sessions
            .message_page(self.id, Some(message.to_owned()), 1, MessageOrder::NewestFirst)
            .await
            .map_err(|error| unread(self.id, &error))?
            .and_then(|page| page.messages.first()?["id"].as_str().map(str::to_owned));
        let (newer, older) = tokio::join!(
            self.read(before.clone(), half, MessageOrder::OldestFirst),
            async {
                match before {
                    Some(_) => self.read(Some(message.to_owned()), half, MessageOrder::NewestFirst).await,
                    None => Ok((Vec::new(), None)),
                }
            },
        );
        let ((mut data, later), (older, earlier)) = (newer?, older?);
        data.reverse();
        data.extend(older);
        Ok((data, earlier, later))
    }
}

fn no_command() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "No such command.")
}

pub(super) fn missing(id: &str) -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, format!("No session {id}."))
}

struct TranscriptQuery {
    after: Option<String>,
    limit: u32,
    order: MessageOrder,
    cursor_order: String,
    filter: Option<String>,
    /// The message its page goes round.
    around: Option<String>,
    /// Words to find in it, who looks, and how many of the messages found to pass over.
    find: Option<String>,
    by: Option<String>,
    from: usize,
}

impl TranscriptQuery {
    fn parse(path: &str) -> Self {
        let query = path.split_once('?').map_or("", |(_, query)| query);
        let get = |key| {
            query
                .split('&')
                .filter_map(|part| part.split_once('='))
                .find(|(name, _)| *name == key)
                .and_then(|(_, value)| {
                    percent_decode_str(&value.replace('+', " "))
                        .decode_utf8()
                        .ok()
                        .map(|value| value.into_owned())
                })
        };
        let cursor = get("cursor").filter(|value| !value.is_empty());
        let mut parts = cursor
            .as_deref()
            .into_iter()
            .flat_map(|text| text.split(':'));
        let from_cursor = parts.next();
        let after = cursor.as_ref().map(|_| parts.next().unwrap_or("").into());
        let given_order = get("order");
        let oldest = given_order.as_deref() == Some("asc")
            || from_cursor.is_some_and(|text| text.starts_with("asc"));
        let limit = get("limit")
            .and_then(|limit| limit.trim().parse::<u32>().ok())
            .filter(|limit| *limit != 0)
            .unwrap_or(100)
            .min(500); // Same upper bound as sessions/:session/open.
        Self {
            after,
            limit,
            order: if oldest {
                MessageOrder::OldestFirst
            } else {
                MessageOrder::NewestFirst
            },
            cursor_order: from_cursor
                .map(str::to_owned)
                .or(given_order)
                .unwrap_or_else(|| "desc".into()),
            filter: get("parentID").or_else(|| parts.next().map(str::to_owned)),
            around: get("around").filter(|id| !id.is_empty()),
            find: get("find"),
            by: get("by").filter(|by| !by.is_empty() && by.len() <= 64),
            from: get("from").and_then(|from| from.parse().ok()).unwrap_or(0),
        }
    }
}

/// The conversations with a run under way, one as clients read it, and its model: for every
/// agent, from the resident's own runs.
/// The one task that feeds the conversations' events to everyone who follows them: what their
/// lines and turns say (not words as they stream, which are for the clients showing them), and
/// what they ask, as it's asked (`permission.asked`, a question's `form.created`). Events the feed
/// itself fell behind on are said missed, for every listener to read again what it follows.
fn feed_events(runs: &SessionRuns, store: SessionStore) -> AgentEventHub {
    let noted = runs.turn_ends();
    let hub = AgentEventHub::after(runs.said_before()).with_ends(Arc::new(move || {
        let now = noted.now();
        kuvo_engine::TurnEnds { reach: now.reach, last: now.last }
    }));
    let mut line = runs.events();
    let mut pending = runs.asks().pending();
    let mut ended = Some(runs.asks().ended());
    let mut known: BTreeSet<AskKey> = pending.borrow().keys().cloned().collect();
    let words = hub.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                changed = pending.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let now = pending.borrow_and_update().clone();
                    for (key, ask) in now.iter().filter(|(key, _)| !known.contains(*key)) {
                        let mut card = super::asks::card(key, ask);
                        super::asks::with_sources(&store, &key.session, std::slice::from_mut(&mut card)).await;
                        let (kind, data) = match &ask.ask {
                            Ask::Permission(_) => ("permission.asked", card),
                            Ask::Question(_) => ("form.created", serde_json::json!({ "form": card })),
                        };
                        words.send(AgentEvent { session: key.session.clone(), kind, data, sequence: None });
                    }
                    known = now.keys().cloned().collect();
                }
                gone = async {
                    match &mut ended {
                        Some(ended) => ended.recv().await,
                        None => std::future::pending().await,
                    }
                } => match gone {
                    Ok(Ended { key, ask, reply }) => {
                        let (kind, data) = match ask {
                            Ask::Permission(_) => (
                                "permission.replied",
                                serde_json::json!({ "sessionID": key.session.clone(), "requestID": key.client_id(false) }),
                            ),
                            Ask::Question(_) => {
                                let answered = matches!(
                                    reply,
                                    Some(Reply::Question(answer))
                                        if !matches!(answer, Answer::Dismissed { .. } | Answer::Queued { dismissed: true, .. })
                                );
                                let id = key.client_id(true);
                                (
                                    if answered { "form.replied" } else { "form.cancelled" },
                                    serde_json::json!({ "id": id, "sessionID": key.session.clone() }),
                                )
                            }
                        };
                        words.send(AgentEvent { session: key.session, kind, data, sequence: None });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => words.missed(),
                    Err(broadcast::error::RecvError::Closed) => ended = None,
                },
                event = line.recv() => match event {
                    // (Pieces of text or thinking aren't events; only when one came is kept.)
                    Ok(event) if event.is_delta() => {
                        if let kuvo_agents::inbox::InboxEvent::Told { session, .. } = &event {
                            words.streamed(session);
                        }
                    }
                    Ok(event) => {
                        let (session, kind, mut data) = event.engine_words();
                        if let Some(turn) = event.ended() {
                            data["turn"] = turn.into();
                        }
                        let sequence = event.sequence();
                        words.send(AgentEvent { session: session.to_owned(), kind, data, sequence });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => words.missed(),
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    });
    hub
}

pub(crate) fn register_reads(inventory: Inventory, list: kuvo_engine::LocalSessions, engine: kuvo_engine::Engine, routes: &mut Registry) {
    let running = inventory.clone();
    let lines = engine.clone();
    routes.register::<active::Spec, _, _>(Access::Any, move |call| {
        let inventory = running.clone();
        let engine = lines.clone();
        async move {
            let busy: serde_json::Map<String, Value> = inventory
                .running
                .as_ref()
                .map(|runs| {
                    let running = runs.running();
                    let turns = runs.turns();
                    let busy = |id: &String| {
                        let mut busy = serde_json::json!({ "type": "busy" });
                        if let Some(turn) = turns.get(id) {
                            busy["turn"] = serde_json::json!(turn);
                        }
                        // What its line says it's doing.
                        if let Some(activity) = engine.activity(id) {
                            busy["activity"] = activity;
                        }
                        busy
                    };
                    running.iter().map(|id| (id.clone(), busy(id))).collect()
                })
                .unwrap_or_default();
            let mut answer = serde_json::json!({ "data": busy });
            // (No turn here follows an engine model.)
            if call.request.path.split_once('?').is_some_and(|(_, query)| {
                query
                    .split('&')
                    .any(|pair| pair.split('=').next() == Some("release-switch"))
            }) {
                answer["engineTurns"] = serde_json::json!([]);
            }
            Ok(RouteReply::json::<200>(
                serde_json::from_value(answer).map_err(|error| super::refuse(error.into()))?,
            ))
        }
    });

    let reading = inventory.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let inventory = reading.clone();
        let list = list.clone();
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_decode_str(given)
                .decode_utf8()
                .map_err(|_| missing(given))?
                .into_owned();
            // `context=0`: as saved, without asking its agent for its model's window.
            let saved = call
                .request
                .path
                .split_once('?')
                .is_some_and(|(_, query)| query.split('&').any(|pair| pair == "context=0"));
            let session = if saved {
                inventory
                    .store
                    .read(&id)
                    .await
                    .map_err(super::refuse)?
                    .map(|header| {
                        session_view::for_clients(
                            header.into_fields(),
                            &inventory.home,
                            |kind| inventory.summarizes(kind),
                        )
                    })
            } else {
                AgentSessionSource::session(&inventory, &id)
                    .await
                    .map_err(super::refuse)?
            };
            let mut session = session.ok_or_else(|| missing(&id))?;
            let catalog = list.catalog();
            if let Some(row) = catalog.row(&id) {
                for field in ["branch", "pull"] {
                    if let Some(value) = row.fact(field) {
                        session.insert(field.into(), value.clone());
                    }
                }
            }

            Ok(RouteReply::json::<200>(read::Status200 {
                data: Value::Object(session),
            }))
        }
    });

    let editing = inventory.clone();
    routes.register::<summarize::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let inventory = editing.clone();
        let engine = engine.clone();
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_decode_str(given).decode_utf8().map_err(|_| missing(given))?;
            let text = call.body.value.as_str();
            let limit = if text.trim().is_empty() { None } else {
                Some(session_view::Compaction::parse(text).map_err(|why| Refusal::new(StatusCode::BAD_REQUEST, why))?)
            };
            let _admitted = engine.admit_agent_prompt(&id).await?;
            let header = inventory.store.read(&id).await.map_err(super::refuse)?.ok_or_else(|| missing(&id))?;
            let view = session_view::for_clients(
                header.into_fields(),
                &inventory.home,
                |kind| inventory.summarizes(kind),
            );
            if view.get("summarize").is_none() {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "This coding agent decides when to summarize."));
            }
            if !inventory.store.set_summary_limit(&id, limit).await.map_err(super::refuse)? {
                return Err(missing(&id));
            }
            let header = AgentSessionSource::session(&inventory, &id).await.map_err(super::refuse)?.ok_or_else(|| missing(&id))?;
            if let Some(feed) = inventory.feed() {
                feed.emit_from("session.metadata.updated", serde_json::json!({"sessionID":id}),
                    header.get("location").and_then(|location| location["directory"].as_str()).map(str::to_owned));
            }
            Ok(RouteReply::json::<200>(summarize::Status200 { data: Value::Object(header) }))
        }
    });
    routes.register::<select_model::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let inventory = inventory.clone();
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_decode_str(given)
                .decode_utf8()
                .map_err(|_| missing(given))?
                .into_owned();
            let model = call.body["model"].clone();
            if inventory
                .switch_model(&id, model, None)
                .await
                .map_err(super::refuse)?
                .is_none()
            {
                return Err(missing(&id));
            }
            Ok(RouteReply::json::<200>(select_model::Status200 {}))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_agents::{permissions::ConfigLocation, session::QuestionAsk};
    use kuvo_store::home::Home;
    use std::{collections::HashMap, time::Duration};

    #[tokio::test]
    async fn a_menu_delete_still_works_when_the_agent_service_could_not_start() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_owned();
        let store = SessionStore::new(home.join("agents/sessions"));
        let id = "ses_noRuntime";
        let header = serde_json::json!({"id":id, "time":{"created":1,"updated":1}, "location":{"directory":home}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let inventory = Inventory { store, running: None, home, agents: None, opencode: None, events: Default::default() };
        let work = inventory.menu_work(id).await.unwrap();
        let read = kuvo_protocol::session_menu::Read { created: 1, used: 1, title: String::new(), work };
        let gone = inventory.delete_menu(id, [(id.to_owned(), read)].into(), Box::new(|go| assert!(go))).await.unwrap();
        assert_eq!(gone, Some([id.to_owned()].into()));
        assert!(inventory.store.read(id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn an_answered_question_tells_the_engines_event_feed() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().to_owned()).unwrap();
        let folder = scratch.path().join("agents/sessions/ses_ask");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("session.json"), br#"{"id":"ses_ask"}"#).unwrap();
        let store = SessionStore::new(scratch.path().join("agents/sessions"));
        let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
        let (agents, failures) = ResidentAgents::start(runtime, HashMap::<AgentKind, Arc<dyn kuvo_agents::roster::Factory>>::new())
            .await
            .unwrap();
        assert!(failures.is_empty());
        let runs = SessionRuns::start(agents, store.clone(), scratch.path().to_owned(), ConfigLocation::Machine);
        let hub = feed_events(&runs, store);
        let mut events = hub.subscribe();
        let turn = runs.asks().for_turn("ses_ask".into(), "turn_1".into());
        let asked = tokio::spawn(async move {
            turn.question(QuestionAsk {
                id: "question_1".into(),
                title: "Which one?".into(),
                fields: Vec::new(),
                tool_call_id: None,
                metadata: Default::default(),
            })
            .await
            .unwrap()
        });
        let mut pending = runs.asks().pending();
        pending.wait_for(|asks| asks.len() == 1).await.unwrap();
        let key = pending.borrow().keys().next().unwrap().clone();
        runs.asks().reply(key.clone(), Reply::Question(Answer::Submitted(Map::new()))).await.unwrap();
        let _ = asked.await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(event) = events.recv().await
                    && event.kind == "form.replied"
                {
                    return event;
                }
            }
        })
        .await
        .expect("the answer reached the engine event feed");
        assert_eq!(reply.session, key.session);
        assert_eq!(reply.data["id"], serde_json::json!(key.client_id(true)));
        assert_eq!(reply.data["sessionID"], serde_json::json!(key.session));
    }
    /// A worktree put away: it comes back with `folder` in it, or doesn't, with `why`.
    struct PutAway {
        folder: std::path::PathBuf,
        why: std::sync::Mutex<Option<&'static str>>,
    }

    impl kuvo_store::folders::Keeper for PutAway {
        fn bring_back<'a>(&'a self, folder: &'a std::path::Path) -> std::pin::Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
            Box::pin(async move {
                assert_eq!(folder, self.folder);
                match *self.why.lock().unwrap() {
                    Some(why) => Err(std::io::Error::other(why)),
                    None => std::fs::create_dir_all(folder),
                }
            })
        }
    }

    #[tokio::test]
    async fn undo_and_redo_bring_a_worktree_back_before_they_touch_its_files() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().to_owned()).unwrap();
        let store = SessionStore::new(scratch.path().join("agents/sessions"));
        let folder = scratch.path().join("tree");
        let header = serde_json::json!({"id":"ses_old","time":{"created":1},"location":{"directory":folder}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let said = serde_json::json!({"id":"msg_one","type":"user","text":"Go","time":{"created":2}});
        store.write_messages("ses_old", vec![said]).await.unwrap();
        let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
        let (agents, _) = ResidentAgents::start(runtime, HashMap::<AgentKind, Arc<dyn kuvo_agents::roster::Factory>>::new()).await.unwrap();
        let runs = SessionRuns::start(agents, store, scratch.path().to_owned(), ConfigLocation::Machine);
        let away = Arc::new(PutAway { folder: folder.clone(), why: std::sync::Mutex::new(Some("Its project’s folder is gone.")) });
        let (folders, keeper): (kuvo_store::folders::Folders, Arc<dyn kuvo_store::folders::Keeper>) = (Default::default(), away.clone());
        folders.kept_by(&keeper);
        runs.use_folders(folders);
        // It can't come back: said, and nothing is put where it was.
        for refused in [runs.stage_revert("ses_old".into(), "msg_one".into()).await.map(drop), runs.clear_revert("ses_old".into()).await.map(drop)] {
            assert_eq!(refused.unwrap_err().to_string(), "Its project’s folder is gone.");
        }
        assert!(!folder.exists());
        *away.why.lock().unwrap() = None;
        runs.stage_revert("ses_old".into(), "msg_one".into()).await.unwrap();
        assert!(folder.is_dir());
        std::fs::remove_dir_all(&folder).unwrap();
        runs.clear_revert("ses_old".into()).await.unwrap();
        assert!(folder.is_dir());
    }

    #[tokio::test]
    async fn an_answer_is_not_published_before_its_question() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().to_owned()).unwrap();
        let store = SessionStore::new(scratch.path().join("agents/sessions"));
        store
            .create(
                serde_json::json!({
                    "id": "ses_ask",
                    "time": { "created": 1 },
                    "location": { "directory": scratch.path() },
                })
                .as_object()
                .unwrap()
                .clone(),
            )
            .await
            .unwrap();
        store
            .write_messages(
                "ses_ask",
                vec![serde_json::json!({
                    "id": "msg_step",
                    "type": "assistant",
                    "time": { "created": 2 },
                    "content": [{ "type": "tool", "id": "call_1", "name": "bash",
                        "state": { "status": "running", "input": {} } }],
                })],
            )
            .await
            .unwrap();
        let path = scratch.path().join("agents/sessions/ses_ask/messages-v1.sqlite");
        let blocked = rusqlite::Connection::open(&path).unwrap();
        let mode: String = blocked
            .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "delete");
        blocked.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
        let (agents, failures) =
            ResidentAgents::start(runtime, HashMap::<AgentKind, Arc<dyn kuvo_agents::roster::Factory>>::new())
                .await
                .unwrap();
        assert!(failures.is_empty());
        let runs = SessionRuns::start(agents, store.clone(), scratch.path().to_owned(), ConfigLocation::Machine);
        let hub = feed_events(&runs, store);
        let mut events = hub.subscribe();
        let turn = runs.asks().for_turn("ses_ask".into(), "turn_1".into());
        let asked = tokio::spawn(async move {
            turn.question(QuestionAsk {
                id: "question_1".into(),
                title: "Which one?".into(),
                fields: Vec::new(),
                tool_call_id: Some("call_1".into()),
                metadata: Default::default(),
            })
            .await
            .unwrap()
        });
        let mut pending = runs.asks().pending();
        pending.wait_for(|asks| asks.len() == 1).await.unwrap();
        let key = pending.borrow().keys().next().unwrap().clone();
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        runs.asks().reply(key, Reply::Question(Answer::Submitted(Map::new()))).await.unwrap();
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        drop(blocked);
        let _ = asked.await.unwrap();
        let mut seen = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            while seen.len() < 2 {
                if let Ok(event) = events.recv().await
                    && matches!(event.kind, "form.created" | "form.replied")
                {
                    seen.push(event.kind);
                }
            }
        })
        .await
        .expect("the question and its answer reached the feed");
        assert_eq!(seen, ["form.created", "form.replied"]);
    }

}
