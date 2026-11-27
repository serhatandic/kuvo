//! An OpenCode conversation on its server: one of its sessions (with the conversation's own ID
//! where it's new), told what to do with prompts, and heard through the server's events. A message
//! sent while it works goes to it at once (`delivery: steer`): OpenCode hears it at its next step,
//! without stopping the tool it runs.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::Engine as _;
use reqwest::Method;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, broadcast, mpsc};

use crate::{
    runtime::AdapterCall,
    session::{
        ActiveTurn, Answer, Decision, Delivery, EventEnvelope, Field, FieldKind, FormOption,
        ModelRef, Outcome, PermissionAsk, Preflight, Prompt, QuestionAsk, Steer, Thread, TurnError,
        TurnEvent, TurnInput, TurnKind, TurnResult, TurnSink, VendorState,
    },
    subagent::{ChildTurn, Messages, Task},
};

use super::{
    events::{Ended, Projection, model_ref},
    carried::{Carried, Under},
    server::{self, Event, Kind, Server, ThreadUse, Use},
};

/// Its session's ID, as kept in the conversation's state (`acpSession`: as an earlier box kept it).
const SESSION: &str = "opencodeSession";
const LEGACY_SESSION: &str = "acpSession";
const INSTRUCTIONS: &str = "opencodeInstructions";
/// Told to stop, it's taken as stopped if it doesn't say it has by then.
const STOP: Duration = Duration::from_secs(10);

/// The model the agent picks itself: none is set for it.
const DEFAULT_MODEL: &str = "default";

#[derive(Clone)]
pub(super) struct Conversation(Arc<Inner>);

struct Inner {
    server: Server,
    session: String,
    directory: PathBuf,
    provider: String,
    state: Mutex<VendorState>,
    held: Mutex<Option<ThreadUse>>,
    after: AfterTurn,
    carried: Arc<Carried>,
}

/// What's done with the server after each turn that ran (its models kept, say).
pub(super) type AfterTurn =
    Box<dyn Fn(&Use) -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;

impl Conversation {
    pub async fn release(&self) {
        drop(self.0.held.lock().await.take());
    }

    pub fn new(
        server: Server,
        provider: String,
        context: crate::session::SessionContext,
        after: AfterTurn,
        carried: Arc<Carried>,
    ) -> Self {
        Self(Arc::new(Inner {
            server,
            session: context.session_id,
            directory: context.directory,
            provider,
            state: Mutex::new(context.state),
            held: Mutex::new(None),
            after,
            carried,
        }))
    }
}

impl Thread for Conversation {
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        Box::pin(async move { self.0.clone().start(input, sink).await })
    }

    fn takes_steers(&self) -> bool {
        true
    }
}

impl Inner {
    async fn start(
        self: Arc<Self>,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        match &input.kind {
            TurnKind::AgentStarted => {
                return Err(io::Error::other("OpenCode begins no turns of its own here."));
            }
            TurnKind::Recover { note } => {
                let note = note.clone();
                return self.take_up(input, &note, sink).await;
            }
            TurnKind::Prompt(_) | TurnKind::Compact => {}
        }
        // (Its subagents as the project's settings have them: in the server's own settings.)
        let custom = sink.custom_subagents().await?;
        let agents = custom.opencode().get("agents").cloned();
        let used = self.server.use_with(agents).await?;
        {
            let mut held = self.held.lock().await;
            if held.is_none() {
                *held = Some(used.keep_thread().await);
            }
        }
        // (Heard from before it's asked, so nothing it says is missed.)
        let events = self.server.events();
        let (native, fresh) = self.native(&used, &input.model, &sink).await?;
        self.prepare(&used, &native, &input).await?;
        let (control, controls) = mpsc::unbounded_channel();
        let after = (self.after)(&used);
        let turn = Arc::new(Live {
            caller: used.caller(),
            native: native.clone(),
            directory: self.directory.clone(),
            control,
            session: self.session.clone(),
            carried: self.carried.clone(),
        });
        let mut listener = Listener {
            session: self.session.clone(),
            carried: self.carried.clone(),
            _used: used,
            after,
            sink: sink.clone(),
            native: native.clone(),
            provider: self.provider.clone(),
            model: input.model.clone(),
            projection: Projection::default(),
            children: HashMap::new(),
            pending_children: HashSet::new(),
            delivered: HashSet::new(),
            sent: HashSet::new(),
            first: String::new(),
            asks: tokio::task::JoinSet::new(),
            turn: turn.clone(),
        };
        let first = match &input.kind {
            TurnKind::Compact => format!("msg_kuvo{}", uuid::Uuid::new_v4().simple()),
            TurnKind::Prompt(prompt) => prompt.id.clone(),
            TurnKind::Recover { .. } | TurnKind::AgentStarted => unreachable!(),
        };
        // (Carried to the next resident, should this one make way while it runs.)
        self.carried.begun(&Under {
            session: self.session.clone(),
            turn: input.id.clone(),
            native: native.clone(),
            directory: self.directory.to_string_lossy().into_owned(),
            first: first.clone(),
            sent: vec![first.clone()],
            compact: matches!(input.kind, TurnKind::Compact),
        });
        let sent = self.send_first(&input, &sink, &turn, &mut listener, &native, &first, fresh).await;
        if let Err(error) = sent {
            self.carried.ended(&self.session);
            return Err(error);
        }
        listener.first = first;
        tokio::spawn(listener.run(events, controls));
        Ok(turn)
    }

    /// Its first message (or summary) handed to it.
    #[allow(clippy::too_many_arguments)]
    async fn send_first(
        &self,
        input: &TurnInput,
        sink: &Arc<dyn TurnSink>,
        turn: &Live,
        listener: &mut Listener,
        native: &str,
        first: &str,
        fresh: bool,
    ) -> io::Result<()> {
        match &input.kind {
            TurnKind::Compact => {
                let id = first;
                listener.note_sent(id);
                sink.event(envelope(TurnEvent::CompactionStarted)).await?;
                turn.caller
                    .call(
                        Method::POST,
                        &format!("api/session/{native}/compact"),
                        Some(&json!({"id": id, "delivery": "steer"})),
                        Some(&self.directory),
                    )
                    .await
                    .map_err(io::Error::from)?;
            }
            TurnKind::Prompt(prompt) => {
                let mut prompt = prompt.clone();
                if let Some(history) = sink.handover(&prompt.id, fresh).await? {
                    prompt.text = format!("{history}\n\nUser message:\n{}", prompt.text);
                }
                listener.note_sent(&prompt.id);
                turn.send(&prompt).await.map_err(io::Error::from)?;
            }
            TurnKind::Recover { .. } | TurnKind::AgentStarted => {}
        }
        Ok(())
    }

    /// A turn the resident before this one left under way: what OpenCode has of it so far told
    /// again from its start (the resident writes the same rows over its own), then heard on as it
    /// goes; what it was asking asked again, with the same asks.
    async fn take_up(
        self: Arc<Self>,
        input: TurnInput,
        note: &crate::hold::TurnNote,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        let under = Under::of(note).ok_or_else(|| io::Error::other("OpenCode's turn note is incomplete."))?;
        let used = self.server.use_it().await?;
        let events = self.server.events();
        let native = under.native.clone();
        let read = used
            .call(Method::GET, &format!("api/session/{native}/message?limit=200&order=desc"), None, Some(&self.directory))
            .await
            .map_err(io::Error::from)?;
        let mut rows = read["data"].as_array().cloned().unwrap_or_default();
        rows.reverse();
        let mut projection = Projection::default();
        let (told, ended) = projection.replay(&rows, &under.first);
        for event in told {
            sink.event(EventEnvelope { position: None, delivery: Delivery::Replay, event }).await?;
        }
        sink.event(EventEnvelope { position: None, delivery: Delivery::Replay, event: TurnEvent::ReplayCaughtUp }).await?;
        let (control, controls) = mpsc::unbounded_channel();
        let after = (self.after)(&used);
        let turn = Arc::new(Live {
            caller: used.caller(),
            native: native.clone(),
            directory: self.directory.clone(),
            control,
            session: self.session.clone(),
            carried: self.carried.clone(),
        });
        // (A message it took is in its rows.)
        let delivered = under
            .sent
            .iter()
            .filter(|id| rows.iter().any(|row| row["id"] == id.as_str()))
            .cloned()
            .collect();
        let mut listener = Listener {
            session: self.session.clone(),
            carried: self.carried.clone(),
            _used: used,
            after,
            sink,
            native: native.clone(),
            provider: self.provider.clone(),
            model: input.model.clone(),
            projection,
            children: HashMap::new(),
            pending_children: HashSet::new(),
            delivered,
            sent: under.sent.iter().cloned().collect(),
            first: under.first.clone(),
            asks: tokio::task::JoinSet::new(),
            turn: turn.clone(),
        };
        self.carried.begun(&under);
        if let Some(ended) = ended {
            tokio::spawn(listener.finish(ended.outcome(None)));
            return Ok(turn);
        }
        for (path, key) in [("permission", "permission"), ("form", "form")] {
            let open = turn
                .caller
                .call(Method::GET, &format!("api/session/{native}/{path}"), None, Some(&self.directory))
                .await
                .ok();
            for ask in open.as_ref().and_then(|open| open["data"].as_array()).into_iter().flatten() {
                match key {
                    "permission" => listener.permission(ask.clone()),
                    _ => listener.question(ask.clone()),
                }
            }
        }
        tokio::spawn(listener.run(events, controls));
        Ok(turn)
    }

    /// Its session: the one it has, else a new one with the conversation's ID (or OpenCode's own,
    /// where that one is taken). Whether it's new.
    async fn native(
        &self,
        used: &Use,
        model: &ModelRef,
        sink: &Arc<dyn TurnSink>,
    ) -> io::Result<(String, bool)> {
        let mut state = self.state.lock().await;
        let kept = state
            .get(SESSION)
            .or_else(|| state.get(LEGACY_SESSION))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(native) = kept.clone() {
            match used
                .call(
                    Method::GET,
                    &format!("api/session/{native}"),
                    None,
                    Some(&self.directory),
                )
                .await
            {
                Ok(_) => {
                    if state.get(SESSION).and_then(Value::as_str) != Some(&native) {
                        state.insert(SESSION.into(), native.clone().into());
                        sink.save_state(state.clone()).await?;
                    }
                    return Ok((native, false));
                }
                Err(failure) if failure.status == Some(404) => {}
                Err(failure) => return Err(failure.into()),
            }
        }
        // (Untitled: OpenCode titles it, as the conversation's title.)
        let mut body = json!({
            "location": {"directory": self.directory},
            "agent": "build",
            "metadata": {"kuvo": {"session": self.session}},
        });
        if let Some(model) = chosen(model) {
            body["model"] = model;
        }
        if kept.as_deref() != Some(&self.session) {
            body["id"] = self.session.clone().into();
        }
        let made = match used
            .call(
                Method::POST,
                "api/session",
                Some(&body),
                Some(&self.directory),
            )
            .await
        {
            Ok(made) => made,
            // (Its ID taken by one of OpenCode's own: one OpenCode names.)
            Err(_) if body.get("id").is_some() => {
                body.as_object_mut().map(|body| body.remove("id"));
                used.call(
                    Method::POST,
                    "api/session",
                    Some(&body),
                    Some(&self.directory),
                )
                .await?
            }
            Err(failure) => return Err(failure.into()),
        };
        let native = made["data"]["id"]
            .as_str()
            .ok_or_else(|| io::Error::other("OpenCode didn't start a session."))?
            .to_owned();
        state.insert(SESSION.into(), native.clone().into());
        state.remove(LEGACY_SESSION);
        state.remove(INSTRUCTIONS);
        sink.save_state(state.clone()).await?;
        Ok((native, true))
    }

    /// What it runs with: the model picked (with its effort), building (never its plan mode), and
    /// the app's instructions where they changed.
    async fn prepare(&self, used: &Use, native: &str, input: &TurnInput) -> io::Result<()> {
        let at = format!("api/session/{native}");
        let info = used
            .call(Method::GET, &at, None, Some(&self.directory))
            .await?;
        let info = &info["data"];
        if let Some(model) = chosen(&input.model)
            && model_ref(&info["model"]).map(|now| (now.provider, now.id, now.variant))
                != model_ref(&model).map(|wanted| (wanted.provider, wanted.id, wanted.variant))
        {
            used.call(
                Method::POST,
                &format!("{at}/model"),
                Some(&json!({"model": model})),
                Some(&self.directory),
            )
            .await?;
        }
        if info["agent"].as_str() == Some("plan") {
            used.call(
                Method::POST,
                &format!("{at}/agent"),
                Some(&json!({"agent": "build"})),
                Some(&self.directory),
            )
            .await?;
        }
        let mut state = self.state.lock().await;
        let told = state
            .get(INSTRUCTIONS)
            .and_then(Value::as_str)
            .unwrap_or("");
        if told != input.instructions {
            let entry = format!("api/experimental/session/{native}/instructions/entries/kuvo");
            match input.instructions.is_empty() {
                true => {
                    let _ = used
                        .call(Method::DELETE, &entry, None, Some(&self.directory))
                        .await;
                }
                false => {
                    used.call(
                        Method::PUT,
                        &entry,
                        Some(&json!({"value": input.instructions})),
                        Some(&self.directory),
                    )
                    .await?;
                }
            }
            state.insert(INSTRUCTIONS.into(), input.instructions.clone().into());
        }
        Ok(())
    }
}

/// The model to set, as OpenCode names it; none for its own pick.
fn chosen(model: &ModelRef) -> Option<Value> {
    if model.id == DEFAULT_MODEL
        || model.provider == crate::accounts::AgentKind::OpenCode.provider()
    {
        return None;
    }
    let mut chosen = json!({"providerID": model.provider, "id": model.id});
    if let Some(variant) = model
        .variant
        .as_deref()
        .filter(|variant| *variant != "default")
    {
        chosen["variant"] = variant.into();
    }
    Some(chosen)
}

/// The turn under way, as the resident holds it.
struct Live {
    caller: server::Caller,
    native: String,
    directory: PathBuf,
    control: mpsc::UnboundedSender<Control>,
    session: String,
    carried: Arc<Carried>,
}

enum Control {
    /// Told to stop, and it didn't say it has.
    Stopped,
    Sent(String),
}

impl Live {
    async fn send(&self, prompt: &Prompt) -> Result<(), server::Failure> {
        let mut body = json!({"id": prompt.id, "text": prompt.text, "delivery": "steer"});
        let files: Vec<Value> = prompt.files.iter().filter_map(file).collect();
        if !files.is_empty() {
            body["files"] = files.into();
        }
        match self
            .caller
            .call(
                Method::POST,
                &format!("api/session/{}/prompt", self.native),
                Some(&body),
                Some(&self.directory),
            )
            .await
        {
            Ok(_) => Ok(()),
            // (Sent before, and kept: the same message, once.)
            Err(failure) if failure.status == Some(409) => Ok(()),
            Err(failure) => Err(failure),
        }
    }
}

/// A file as its prompt takes it: a picture inline, another by its path.
fn file(file: &crate::session::PromptFile) -> Option<Value> {
    let uri = match (&file.data, &file.path) {
        (Some(data), _) => format!("data:{};base64,{data}", file.mime),
        (None, Some(path)) if file.mime.starts_with("image/") => match std::fs::read(path) {
            Ok(bytes) => format!(
                "data:{};base64,{}",
                file.mime,
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ),
            Err(_) => url_of(path),
        },
        (None, Some(path)) => url_of(path),
        (None, None) if !file.uri.is_empty() => file.uri.clone(),
        (None, None) => return None,
    };
    let mut part = json!({"uri": uri});
    if let Some(name) = &file.name {
        part["name"] = name.clone().into();
    }
    Some(part)
}

fn url_of(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = if text.starts_with('/') {
        text
    } else {
        format!("/{text}")
    };
    format!(
        "file://{}",
        text.split('/')
            .map(server::encode)
            .collect::<Vec<_>>()
            .join("/")
    )
}

impl ActiveTurn for Live {
    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(async move {
            let _ = self.control.send(Control::Sent(prompt.id.clone()));
            self.carried.sent(&self.session, &prompt.id);
            match self.send(&prompt).await {
                Ok(()) => Ok(Steer::Accepted),
                Err(_) => Ok(Steer::Declined),
            }
        })
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let _ = self
                .caller
                .call(
                    Method::POST,
                    &format!("api/session/{}/interrupt", self.native),
                    None,
                    Some(&self.directory),
                )
                .await;
            let control = self.control.clone();
            tokio::spawn(async move {
                tokio::time::sleep(STOP).await;
                let _ = control.send(Control::Stopped);
            });
            Ok(())
        })
    }
}

/// A turn the box before this one left under way on the server, which this one doesn't go on
/// with: stopped there, if the server still runs.
pub(super) async fn stop_left(server: &Server, under: &Under) {
    if let Some(used) = server.use_running().await {
        let _ = used
            .call(
                Method::POST,
                &format!("api/session/{}/interrupt", under.native),
                None,
                Some(Path::new(&under.directory)),
            )
            .await;
    }
}

/// A subagent's session, shown as its own conversation.
struct Child {
    turn: ChildTurn,
    projection: Projection,
}

/// What hears the server for one turn, and tells the conversation.
struct Listener {
    session: String,
    carried: Arc<Carried>,
    /// Holds the server while the turn runs: let go as it ends.
    _used: Use,
    /// Done once the turn ran.
    after: futures_util::future::BoxFuture<'static, ()>,
    sink: Arc<dyn TurnSink>,
    native: String,
    provider: String,
    model: ModelRef,
    projection: Projection,
    /// Its subagents' sessions, each its own conversation.
    children: HashMap<String, Child>,
    /// Sessions it started for a subagent, not yet tied to the step that started them.
    pending_children: HashSet<String>,
    delivered: HashSet<String>,
    sent: HashSet<String>,
    first: String,
    asks: tokio::task::JoinSet<()>,
    turn: Arc<Live>,
}

impl Listener {
    fn note_sent(&mut self, id: &str) {
        self.sent.insert(id.to_owned());
    }

    async fn run(
        mut self,
        mut events: broadcast::Receiver<Arc<Event>>,
        mut controls: mpsc::UnboundedReceiver<Control>,
    ) {
        let outcome = loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => match self.on(&event).await {
                        Ok(Some(outcome)) => break outcome,
                        Ok(None) => {}
                        // (Its resident went, making way for the next, which takes the turn up:
                        // nothing of it ends here, and its asks wait for that one.)
                        Err(_) => {
                            self.asks.abort_all();
                            return;
                        }
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(outcome) = self.settled().await {
                            break outcome;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break Outcome::AgentExited(None),
                },
                control = controls.recv() => match control {
                    Some(Control::Sent(id)) => { self.sent.insert(id); }
                    Some(Control::Stopped) | None => break Outcome::Interrupted,
                },
            }
        };
        self.finish(outcome).await;
    }

    /// One of the server's events: whether it ended the turn.
    async fn on(&mut self, event: &Event) -> io::Result<Option<Outcome>> {
        let data = &event.data;
        match event.kind {
            Kind::Exited => return Ok(Some(Outcome::AgentExited(None))),
            Kind::Reconnected => return Ok(self.settled().await),
            _ => {}
        }
        let session = data["sessionID"]
            .as_str()
            .or_else(|| data["form"]["sessionID"].as_str())
            .unwrap_or("");
        let ours = session == self.native;
        // (Its title is the conversation's, not the turn's: `titles` takes it whenever it comes.
        // A subagent's comes only in its turn, as the rest of it.)
        if ours && event.kind == Kind::Renamed {
            return Ok(None);
        }
        let child = self.children.contains_key(session) || self.pending_children.contains(session);
        match event.kind {
            Kind::SessionCreated if data["parentID"].as_str() == Some(&self.native) => {
                self.pending_children.insert(session.to_owned());
                return Ok(None);
            }
            Kind::PermissionAsked if ours || child => {
                self.permission(data.clone());
                return Ok(None);
            }
            Kind::FormCreated if ours || child => {
                self.question(data["form"].clone());
                return Ok(None);
            }
            Kind::PermissionReplied | Kind::FormReplied | Kind::FormCancelled if ours || child => {
                let id = data["requestID"]
                    .as_str()
                    .or_else(|| data["id"].as_str())
                    .unwrap_or("");
                self.sink.cancel_ask(id).await?;
                return Ok(None);
            }
            _ => {}
        }
        if child {
            self.child(session, event).await?;
            return Ok(None);
        }
        if !ours {
            return Ok(None);
        }
        if event.kind == Kind::InboxDelivered
            && let Some(id) = data["inboxID"].as_str()
        {
            self.delivered.insert(id.to_owned());
            return Ok(None);
        }
        if let Some(ended) = Ended::of(event.kind, data) {
            // (A message sent as it ended starts it again: the turn goes on with it.)
            let waiting = self.sent.iter().any(|id| !self.delivered.contains(id));
            if waiting && matches!(ended, Ended::Succeeded) {
                return Ok(None);
            }
            for event in self.projection.end(&ended) {
                self.sink.event(envelope(event)).await?;
            }
            return Ok(Some(ended.outcome(self.projection.limit.take())));
        }
        let mut told = self.projection.on(event.kind, data);
        if event.kind == Kind::ToolProgress
            && let Some(native) = data["metadata"]["sessionID"].as_str()
            && self.pending_children.remove(native)
        {
            self.adopt_child(native, data["id"].as_str().unwrap_or(""))
                .await?;
        }
        for event in &mut told {
            // (A subagent's step names its conversation here.)
            if let TurnEvent::Tool { metadata, .. } = event
                && let Some(native) = metadata.get("sessionID").and_then(Value::as_str)
                && let Some(child) = self.children.get(native)
            {
                metadata.insert("sessionID".into(), child.turn.id().into());
            }
        }
        for event in told {
            self.sink.event(envelope(event)).await?;
        }
        Ok(None)
    }

    /// A subagent's session: its own conversation, from the step that started it.
    async fn adopt_child(&mut self, native: &str, call: &str) -> io::Result<()> {
        let input = self.projection_input(call);
        let task = Task {
            requested_model: None,
            call: call.to_owned(),
            title: input["description"]
                .as_str()
                .unwrap_or("A subagent's task")
                .to_owned(),
            prompt: input["prompt"].as_str().map(str::to_owned),
            agent: input["agent"].as_str().map(str::to_owned),
            model: self.model.clone(),
            background: false,
            messages: Messages::unavailable(&self.provider),
        };
        let turn = self.sink.subagent(task).await?;
        self.children.insert(
            native.to_owned(),
            Child {
                turn,
                projection: Projection::default(),
            },
        );
        Ok(())
    }

    fn projection_input(&self, call: &str) -> Value {
        self.projection.input(call).cloned().unwrap_or(Value::Null)
    }

    async fn child(&mut self, session: &str, event: &Event) -> io::Result<()> {
        let Some(child) = self.children.get_mut(session) else {
            return Ok(());
        };
        if let Some(ended) = Ended::of(event.kind, &event.data) {
            for told in child.projection.end(&ended) {
                child.turn.event(told).await?;
            }
            let outcome = ended.outcome(None);
            child.turn.finish(outcome).await?;
            self.children.remove(session);
            return Ok(());
        }
        for told in child.projection.on(event.kind, &event.data) {
            child.turn.event(told).await?;
        }
        Ok(())
    }

    /// After its feed dropped: whether the turn ended meanwhile, as its session says.
    async fn settled(&mut self) -> Option<Outcome> {
        let active = self
            .turn
            .caller
            .call(Method::GET, "api/session/active", None, None)
            .await
            .ok()?;
        let busy = match &active["data"] {
            Value::Array(ids) => ids.iter().any(|id| id.as_str() == Some(&self.native)),
            Value::Object(ids) => ids
                .get(&self.native)
                .is_some_and(|busy| busy.as_bool() != Some(false)),
            _ => false,
        };
        if busy {
            return None;
        }
        let info = self
            .turn
            .caller
            .call(
                Method::GET,
                &format!("api/session/{}", self.native),
                None,
                Some(&self.turn.directory),
            )
            .await
            .ok()?;
        Some(match info["data"]["outcome"].as_str() {
            Some("failed") => Outcome::Failed(TurnError {
                kind: "engine".into(),
                message: "OpenCode stopped with an error.".into(),
                status: None,
                limit: None,
            }),
            Some("interrupted") => Outcome::Interrupted,
            _ => Outcome::Succeeded,
        })
    }

    async fn finish(mut self, outcome: Outcome) {
        self.carried.ended(&self.session);
        let ended = match &outcome {
            Outcome::Succeeded => Ended::Succeeded,
            Outcome::Failed(error) => Ended::Failed(error.clone()),
            _ => Ended::Interrupted,
        };
        for event in self.projection.end(&ended) {
            let _ = self.sink.event(envelope(event)).await;
        }
        for (_, child) in self.children.drain() {
            let _ = child.turn.finish(Outcome::Interrupted).await;
        }
        self.asks.abort_all();
        let _ = self.sink.cancel_asks().await;
        let took_prompt = self.delivered.contains(&self.first);
        let ran = matches!(outcome, Outcome::Succeeded);
        let _ = self
            .sink
            .event(envelope(TurnEvent::Finished(TurnResult {
                outcome,
                took_prompt,
                missed: vec![],
            })))
            .await;
        if ran {
            self.after.await;
        }
    }

    /// One of its permission asks, answered by the conversation's rules or by you.
    fn permission(&mut self, data: Value) {
        let sink = self.sink.clone();
        let turn = self.turn.clone();
        let strings = |value: &Value| -> Vec<String> {
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let id = data["id"].as_str().unwrap_or("").to_owned();
        let session = data["sessionID"].as_str().unwrap_or("").to_owned();
        let ask = PermissionAsk {
            id: id.clone(),
            tool_call_id: data["source"]["id"].as_str().map(str::to_owned),
            action: data["action"].as_str().unwrap_or("").to_owned(),
            resources: strings(&data["resources"]),
            save: strings(&data["save"]),
            message: data["message"].as_str().map(str::to_owned),
            metadata: data["metadata"].as_object().cloned().unwrap_or_default(),
            sandboxed: None,
            already_weighed: false,
            unclassified: false,
        };
        self.asks.spawn(async move {
            let decision = match sink.preflight(ask.clone(), false).await {
                Ok(Preflight::Deny) => Ok(Decision::Reject),
                _ => sink.permission(ask).await,
            };
            // (The box going away: it's asked again by the next one.)
            let Ok(decision) = decision else {
                return;
            };
            let decision = match decision {
                Decision::Once => "once",
                Decision::Always => "always",
                Decision::Reject => "reject",
            };
            let _ = turn
                .caller
                .call(
                    Method::POST,
                    &format!("api/session/{session}/permission/{id}/reply"),
                    Some(&json!({"decision": decision})),
                    None,
                )
                .await;
        });
    }

    /// One of its questions, as the app's card; your answer goes back to it.
    fn question(&mut self, form: Value) {
        let sink = self.sink.clone();
        let turn = self.turn.clone();
        let id = form["id"].as_str().unwrap_or("").to_owned();
        let session = form["sessionID"].as_str().unwrap_or("").to_owned();
        let mut metadata = Map::new();
        metadata.insert("kind".into(), "form".into());
        if let Some(own) = form["metadata"].as_object() {
            metadata.extend(own.clone());
        }
        let ask = QuestionAsk {
            id: id.clone(),
            title: form["title"].as_str().unwrap_or("A question").to_owned(),
            fields: form["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(field)
                .collect(),
            tool_call_id: form["metadata"]["tool"]["id"].as_str().map(str::to_owned),
            metadata,
        };
        self.asks.spawn(async move {
            let at = format!("api/session/{session}/form/{id}");
            match sink.question(ask).await {
                Ok(Answer::Submitted(answer)) => {
                    let _ = turn
                        .caller
                        .call(
                            Method::POST,
                            &format!("{at}/reply"),
                            Some(&json!({"answer": answer})),
                            None,
                        )
                        .await;
                }
                Ok(Answer::Dismissed { reason }) => {
                    let at = match reason {
                        Some(words) => format!("{at}?message={}", server::encode(&words)),
                        None => at,
                    };
                    let _ = turn.caller.call(Method::DELETE, &at, None, None).await;
                }
                Err(_) => {}
            }
        });
    }
}

/// One of a form's fields, as the app's card shows it.
fn field(field: &Value) -> Option<Field> {
    let options = |field: &Value| -> Vec<FormOption> {
        field["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let value = option["value"].as_str()?.to_owned();
                Some(FormOption {
                    label: option["label"].as_str().unwrap_or(&value).to_owned(),
                    description: option["description"].as_str().map(str::to_owned),
                    value,
                })
            })
            .collect()
    };
    if field["hidden"] == true {
        return None;
    }
    let custom = field["custom"] == true;
    let kind = match field["type"].as_str()? {
        "string" | "number" | "integer" => FieldKind::String {
            options: options(field),
            custom,
            format: field["format"].as_str().map(str::to_owned),
        },
        "multiselect" => FieldKind::MultiSelect {
            options: options(field),
            custom,
        },
        "boolean" => FieldKind::Boolean,
        "external" => FieldKind::External {
            url: field["url"].as_str().map(str::to_owned),
        },
        _ => return None,
    };
    Some(Field {
        key: field["key"].as_str()?.to_owned(),
        title: field["title"].as_str().map(str::to_owned),
        description: field["description"].as_str().map(str::to_owned),
        required: field["required"] == true,
        kind,
    })
}

fn envelope(event: TurnEvent) -> EventEnvelope {
    EventEnvelope {
        position: None,
        delivery: Delivery::Live,
        event,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_question_form_is_the_apps_card() {
        let form = json!([
            {"key": "q0", "title": "Size", "description": "Which size?", "type": "string", "custom": true,
             "options": [{"value": "Small", "label": "Small", "description": "A little"}, {"value": "Large", "label": "Large"}]},
            {"key": "q1", "type": "multiselect", "options": [{"value": "Red", "label": "Red"}]},
            {"key": "q2", "type": "string", "hidden": true},
        ]);
        let fields: Vec<Field> = form.as_array().unwrap().iter().filter_map(field).collect();
        assert_eq!(fields.len(), 2);
        let FieldKind::String {
            options, custom, ..
        } = &fields[0].kind
        else {
            panic!("a choice")
        };
        assert!(*custom);
        assert_eq!(
            (options[0].value.as_str(), options[0].description.as_deref()),
            ("Small", Some("A little"))
        );
        assert!(matches!(fields[1].kind, FieldKind::MultiSelect { .. }));
    }

    #[test]
    fn its_model_is_set_with_its_effort_and_its_own_pick_is_left_to_it() {
        let model = |provider: &str, id: &str, variant: Option<&str>| ModelRef {
            provider: provider.into(),
            id: id.into(),
            variant: variant.map(str::to_owned),
        };
        assert_eq!(
            chosen(&model("opencode-go", "deepseek", Some("high"))),
            Some(json!({"providerID": "opencode-go", "id": "deepseek", "variant": "high"}))
        );
        assert_eq!(
            chosen(&model("standin", "scripted", Some("default"))),
            Some(json!({"providerID": "standin", "id": "scripted"}))
        );
        assert_eq!(chosen(&model("opencode-agent", "default", None)), None);
    }

    #[test]
    fn a_picture_goes_inline_and_another_file_by_its_path() {
        let folder = tempfile::tempdir().unwrap();
        let picture = folder.path().join("a b.png");
        std::fs::write(&picture, b"png").unwrap();
        let of = |path: PathBuf, mime: &str| crate::session::PromptFile {
            uri: String::new(),
            mime: mime.into(),
            name: Some("x".into()),
            path: Some(path),
            data: None,
        };
        assert_eq!(
            file(&of(picture.clone(), "image/png")).unwrap()["uri"],
            "data:image/png;base64,cG5n"
        );
        let uri = file(&of(picture, "application/zip")).unwrap()["uri"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            uri.starts_with("file:///") && uri.ends_with("/a%20b.png"),
            "{uri}"
        );
    }
}
